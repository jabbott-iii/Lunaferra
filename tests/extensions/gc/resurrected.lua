-- Weak tables and the objects that counting queues for finalization (ADR-0049): before a finalizer
-- runs, its table, and every object only the tables waiting for finalizers reach, leave every table
-- of weak values, as §2.5.4 of the Lua 5.5 manual says; they stay weak keys until they are freed.
-- PUC-Rio Lua 5.5.1 finds such a table only at a collection, where Lunaferra's counting finds it at
-- once, so resurrected.out holds the output written from the memory spec. The finalizers that run
-- when the state is dropped take nothing out, as `lua_close` does. Until the conformance runner
-- (M2.14) runs it, `crates/vm/tests/scripts.rs` runs it through the VM (ADR-0049).

local function count(t)
  local n = 0
  local key = next(t)
  while key != nil do
    n = n + 1
    key = next(t, key)
  end
  return n
end

local keys = setmetatable({}, {__mode = "k"})
local values = setmetatable({}, {__mode = "v"})
local both = setmetatable({}, {__mode = "kv"})
local held = {}

-- The table leaves the weak values with the child only it reaches, and stays a weak key until the
-- finalizer returns and its last reference goes. Each part is made inside a function that returns,
-- so no register that a statement used for its own work still holds one.
local function make()
  local o = setmetatable({name = "o"}, {__gc = function(o)
    print("finalize", o.name, values.o, values.child, keys[o], both.o, values.held == held)
  end})
  local child = {}
  o.child = child
  values.o, values.child, values.held = o, child, held
  keys[o], both.o = "a weak key", o
  return o
end
local o = make()
o = nil
print("after", count(keys), count(values), count(both))

-- Two tables whose counts reach 0 together leave the weak values together, before either
-- finalizer runs.
local pair_gc = {__gc = function(o) print("finalize", o.name, values.first, values.second) end}
local function make_pair()
  local first = setmetatable({name = "first"}, pair_gc)
  local second = setmetatable({name = "second"}, pair_gc)
  values.first, values.second = first, second
  return {first, second}
end
local pair = make_pair()
pair = nil
print("after the pair", count(values))

-- A table finalized when the state is dropped stays in the weak values.
global survivor = setmetatable({}, {__gc = function(o)
  print("at the drop", values.survivor == o)
end})
values.survivor = survivor
print("the end of the script")
