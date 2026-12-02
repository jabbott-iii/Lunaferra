-- Finalizers that the loop collector queues (ADR-0018, ADR-0021): one collection finalizes the
-- marked tables it finds in the reverse of the order they were marked, before the statement after
-- the call that ran it; a finalizer that stores its table brings the loop back, unmarked, so a
-- later collection frees it without a finalizer; a collection inside a finalizer runs nothing; and
-- the schedule by allocation count runs collections without `collectgarbage()`, until
-- `collectgarbage("stop")`. The schedule's points differ from PUC-Rio Lua 5.5.1's, so order.out
-- holds the output written from the memory spec. Until the conformance runner (M2.14) runs it,
-- `crates/vm/tests/scripts.rs` runs it through the VM (ADR-0049).

local gc = {__gc = function(o) print("finalize", o.name) end}

-- A loop of three tables and a table that refers to itself, marked a, b, c, then d.
local function loops()
  local a = setmetatable({name = "a"}, gc)
  local b = setmetatable({name = "b"}, gc)
  local c = setmetatable({name = "c"}, gc)
  a.next, b.next, c.next = b, c, a
  local d = setmetatable({name = "d"}, gc)
  d.self = d
end
collectgarbage("stop")
loops()
print("before the collection")
collectgarbage()
print("after the collection")

-- A finalizer that stores its table brings its loop back; once the loop is dropped again, a
-- collection frees it, and runs no finalizer, because nothing marked the table again.
local saved = {}
local function resurrecting()
  local g = setmetatable({name = "g"}, {__gc = function(o)
    print("finalize", o.name)
    saved.g = o
  end})
  g.self = g
end
resurrecting()
collectgarbage()
print("back", saved.g.name)
saved.g = nil
collectgarbage()
print("gone without a finalizer")

-- No collection runs while a finalizer runs, so `collectgarbage()` returns `nil` there.
local function nested()
  local h = setmetatable({name = "h"}, {__gc = function(o)
    print("inside a finalizer", collectgarbage())
  end})
  h.self = h
end
nested()
collectgarbage()

-- Stopped, the schedule runs nothing, and a dropped loop waits for `collectgarbage()`.
local function stopped()
  local f = setmetatable({name = "f"}, gc)
  f.self = f
end
stopped()
print("stopped", collectgarbage("isrunning"))
collectgarbage()
print("collected")

-- With a pause of 0, the schedule runs a collection at the first safe point after any allocation,
-- so a loop's finalizer runs as soon as the loop is dropped, with no `collectgarbage()`.
collectgarbage("restart")
print("previous pause", collectgarbage("param", "pause", 0))
local function scheduled()
  local e = setmetatable({name = "e"}, gc)
  e.self = e
end
scheduled()
print("after the scheduled collection")
collectgarbage("param", "pause", 100)
