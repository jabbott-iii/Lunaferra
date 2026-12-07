-- The Lua 5.5 twin of ../coroutine.lua. Its kinds counts the values it gets from 1, as Lua's
-- tables do, where the script's counts them from 0, and its generator's numeric for runs to 3,
-- the last value it takes, where the script's stops before 4, so each line prints what the
-- script's prints, with the chunk name `coroutine.lua` and the lines of this file, which keeps
-- the script's statements line for line. Its other statements are the script's, word for word.
-- `cargo xtask record` runs this script on PUC-Rio Lua 5.5.1 and saves what it prints to
-- coroutine.out. The comments above each group of calls are the script's, word for word, and say
-- what the group checks. Like the script, it prints a thread's or a table's type, never its text,
-- which holds an address in PUC-Rio and an object ID in Lunaferra (ADR-0019).

-- show prints how many values it gets and what they are, kinds the type of each, and closer makes
-- a value whose __close prints its name and the error it gets.
local function show(...) print(select("#", ...), ...) end
local function kinds(...) local t = {...}; for i = 1, select("#", ...) do t[i] = type(t[i]) end; print(table.unpack(t, 1, select("#", ...))) end
local function with(mt) return setmetatable({}, mt) end
local function closer(name) return with({__close = function(_, e) print("close", name, e) end}) end

-- resume passes its arguments to the body, then to the yield the body waits in, and yield passes
-- its arguments back, after true; the body's return values end it, and a dead coroutine refuses.
local co = coroutine.create(function(a, b) show("start", a, b); local c, d = coroutine.yield(a + b, a * b); show("then", c, d); local e = coroutine.yield(); return "ret", e, nil end)
print(type(co), coroutine.status(co))
show(coroutine.resume(co, 2, 3))
print(coroutine.status(co))
show(coroutine.resume(co, "x", "y", "extra"))
show(coroutine.resume(co, 7))
print(coroutine.status(co))
show(coroutine.resume(co))
show(coroutine.resume(coroutine.create(function(...) return select("#", ...), ... end), nil, nil))

-- running gives the running coroutine and false, or the main thread and true, which status
-- names running, or normal while a coroutine runs, and which resume and close refuse.
local main, ismain = coroutine.running()
print(type(main), ismain, coroutine.status(main), main == coroutine.running())
local outer
outer = coroutine.create(function() local inner = coroutine.create(function() local me, m = coroutine.running(); print(coroutine.status(outer), coroutine.status(main), coroutine.status(me), m, me == outer); return coroutine.resume(outer) end); return coroutine.resume(inner) end)
show(coroutine.resume(outer))
show(coroutine.resume(main))
show(coroutine.resume(coroutine.create(function() return coroutine.resume(main) end)))
show(coroutine.resume(coroutine.create(function() return coroutine.resume(coroutine.running()) end)))
show(pcall(coroutine.close, main))
show(pcall(function() return coroutine.close() end))
show(pcall(function() return coroutine.close(main) end))
show(coroutine.resume(coroutine.create(function() return pcall(coroutine.close, main) end)))
show(coroutine.resume(coroutine.create(function() local me = coroutine.running(); return coroutine.resume(coroutine.create(function() return pcall(function() return coroutine.close(me) end) end)) end)))

-- isyieldable is false on the main thread and inside a sort's comparator, and true in a coroutine
-- and for one that waits or is dead; yield from the main thread or a comparator is an error.
print(coroutine.isyieldable(), coroutine.isyieldable(main), coroutine.isyieldable(coroutine.create(print)))
show(coroutine.resume(coroutine.create(function() return coroutine.isyieldable(), coroutine.isyieldable(coroutine.running()), coroutine.isyieldable(main) end)))
show(coroutine.resume(coroutine.create(function() local seen = {}; table.sort({3, 1, 2}, function(a, b) seen.v = coroutine.isyieldable(); return a < b end); return seen.v end)))
show(coroutine.resume(coroutine.create(function() local me = coroutine.running(); return coroutine.resume(coroutine.create(function() return coroutine.isyieldable(me) end)) end)))
local done = coroutine.create(function() end); coroutine.resume(done); print(coroutine.isyieldable(done))
show(pcall(coroutine.yield, 1))
show(coroutine.resume(coroutine.create(function() table.sort({3, 1, 2}, function(a, b) coroutine.yield(); return a < b end) end)))

-- A coroutine yields across pcall, xpcall, and a metamethod, which go on when it is resumed.
local lazy = with({__index = function(t, k) return coroutine.yield(k) end})
local across = coroutine.create(function() local ok, v = pcall(function() return lazy.key end); local ok2, w = xpcall(function() return coroutine.yield("x") end, print); return ok, v, ok2, w end)
show(coroutine.resume(across))
show(coroutine.resume(across, "value"))
show(coroutine.resume(across, "again"))
local yc = coroutine.wrap(function() do local a <close> = with({__close = function() coroutine.yield("in close") end}) end; return "after" end)
show(yc())
show(yc())

-- An error ends a coroutine: resume returns false and the error's value, as it was raised.
local bad = coroutine.create(function() local x; return x.field end)
show(coroutine.resume(bad))
print(coroutine.status(bad), coroutine.isyieldable(bad))
show(coroutine.resume(bad))
show(coroutine.resume(coroutine.create(function() error("plain", 0) end)))
kinds(coroutine.resume(coroutine.create(function() error({}) end)))
show(coroutine.resume(coroutine.create(function() error() end)))

-- A function of wrap gives the values alone, and raises an error with its caller's position
-- before a string, but none when pcall calls it; it closes a coroutine an error ended first.
local gen = coroutine.wrap(function(a) local b = coroutine.yield(a + 1); return b * 2, "two" end)
show(gen(1))
show(gen(10))
show(pcall(gen))
show(pcall(function() return gen() end))
show(pcall(function() return coroutine.wrap(function() error("oops") end)() end))
show(pcall(function() return coroutine.wrap(function() error("bare", 0) end)() end))
kinds(pcall(function() return coroutine.wrap(function() error({}) end)() end))
show(pcall(coroutine.wrap(function() error("by pcall") end)))
local w = coroutine.wrap(function() local a <close> = closer("a"); coroutine.yield(1); error("late") end)
show(w())
show(pcall(function() return w() end))
show(pcall(function() return w() end))
local w2 = coroutine.wrap(function() local a <close> = closer("a"); local b <close> = with({__close = function() error("from close") end}); error("first") end)
show(pcall(function() return w2() end))
for v in coroutine.wrap(function() for i = 1, 3 do coroutine.yield(i, i * i) end end) do print("gen", v) end
coroutine.wrap(function() local me, m = coroutine.running(); print(type(me), m, coroutine.status(me)) end)()

-- close closes a suspended coroutine's pending <close> variables, the last opened first, each
-- with a nil error, and returns true; a coroutine an error ended passes them the error, and
-- close returns false and the error, which an error in a __close replaces.
local c1 = coroutine.create(function() local a <close> = closer("a"); local b <close> = closer("b"); coroutine.yield(); print("never") end)
show(coroutine.resume(c1))
show(coroutine.close(c1))
print(coroutine.status(c1))
show(coroutine.close(c1))
show(coroutine.resume(c1))
show(coroutine.close(coroutine.create(print)))
local c2 = coroutine.create(function() local a <close> = closer("a"); error("boom") end)
show(coroutine.resume(c2))
show(coroutine.close(c2))
show(coroutine.close(c2))
local c3 = coroutine.create(function() local a <close> = closer("a"); local b <close> = with({__close = function(_, e) error("in close") end}); coroutine.yield() end)
show(coroutine.resume(c3))
show(coroutine.close(c3))
local c4 = coroutine.create(function() local a <close> = with({__close = function() coroutine.yield() end}); coroutine.yield() end)
show(coroutine.resume(c4))
show(coroutine.close(c4))

-- A coroutine closes itself with close(): its resume returns true, or false and an error from a
-- __close, which it keeps for a later close.
local selfc = coroutine.create(function() local a <close> = closer("a"); coroutine.close(); print("never") end)
show(coroutine.resume(selfc))
print(coroutine.status(selfc))
local selff = coroutine.create(function() local a <close> = with({__close = function() error("self") end}); coroutine.close(coroutine.running()) end)
show(coroutine.resume(selff))
show(coroutine.close(selff))
show(coroutine.close(selff))
show(coroutine.wrap(function() local a <close> = closer("w"); coroutine.close(); print("never") end)())
show(pcall(function() return coroutine.wrap(function() local a <close> = with({__close = function() error("wself") end}); coroutine.close() end)() end))

-- Resumes nested too deep, and the errors of each function's arguments.
local function nest(n) if n == 0 then return "bottom" end local ok, v = coroutine.resume(coroutine.create(nest), n - 1); return v end
print(nest(300))
show(pcall(coroutine.create, 1))
show(pcall(function() return coroutine.create() end))
show(pcall(coroutine.resume, {}))
show(pcall(function() return coroutine.status() end))
show(pcall(function() return coroutine.wrap("f") end))
show(pcall(function() return coroutine.close(nil) end))
show(pcall(function() return coroutine.isyieldable(1) end))
