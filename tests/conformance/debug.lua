-- The debug library as Lua 5.5 has it: traceback of the running thread, of a message handler's
-- error, and of a coroutine; getinfo with each option, on levels and on functions, with the names
-- callers give functions; getlocal and setlocal on levels and coroutines; getupvalue, setupvalue,
-- upvalueid, and upvaluejoin; sethook and gethook with call, return, line, and count events;
-- getmetatable and setmetatable past __metatable; getregistry, getuservalue, and setuservalue; and
-- the errors each function's arguments raise, caught by `pcall` and printed. The conformance
-- runner compares what this script prints with reference/debug.out, which PUC-Rio Lua 5.5.1
-- printed for its twin, reference/debug.lua. Locals and upvalues count from 0 here (ADR-0024), and
-- it prints no function's text, nor an upvalue's ID, which differ by design (ADR-0019).

-- show prints how many values it gets and what they are; fields prints the fields of a table that
-- names lists, in its order; sorted prints the keys of a table in order.
local function show(...) print(select("#", ...), ...) end
local function fields(t, names) local out = {}; for k in names:gmatch("%S+") do out[#out] = k + "=" + tostring(t[k]) end; print(table.concat(out, " ")) end
local function sorted(t) local keys = {}; for k in pairs(t) do keys[#keys] = k end; table.sort(keys); for i = 0, #keys do keys[i] = tostring(keys[i]) end; print(table.concat(keys, " ")) end
local ALL = "source short_src linedefined lastlinedefined what currentline nups nparams isvararg name namewhat istailcall extraargs"

-- traceback writes the message, then each level from 1 down: its chunk and line, and the name its
-- caller gave its function, a main chunk, or where a Lua function starts; a line for tail calls;
-- the host's level as [C]: in ?; and past 22 levels, the first 10, a count, and the last 11.
local function inner() return debug.traceback("here") end
local function outer() local t = inner(); return t end
print(outer())
local mod = {}
function mod.deep(n) if n == 0 then local t = debug.traceback("deep", 1); return t end; return mod.deep(n - 1) end
print(mod.deep(3))
print(debug.traceback())
print(debug.traceback("level 0", 0))
print(debug.traceback("level 2", 2))
print(debug.traceback("past the last", 50))
print(debug.traceback(nil, 1))
print(type(debug.traceback({})), debug.traceback(true), debug.traceback(false, 1))
local function down(n) if n == 0 then return debug.traceback("long") end; local t = down(n - 1); return t end
print(down(30))
print(select(1, pcall(debug.traceback, "through pcall")))
local function anonymous() return (function() local t = debug.traceback("anonymous"); return t end)() end
print(anonymous())

-- A message handler runs on the levels of the error, so its traceback starts at the function that
-- raised it: error itself, or the Lua function whose operation failed.
local function fails(how) if how then error("by error") end; local x; return x + 1 end
print(select(1, xpcall(fails, debug.traceback, true)))
print(select(1, xpcall(fails, debug.traceback, false)))
print(select(1, xpcall(fails, function(m) return debug.traceback(m, 2) end, true)))

-- A coroutine's traceback starts at level 0, where it waits, and is empty before it starts; one that
-- an error ended keeps its levels; the running thread given as itself starts at level 1.
local co = coroutine.create(function(a) local x = a; coroutine.yield(x); error("ended") end)
print(debug.traceback(co))
coroutine.resume(co, 5)
print(debug.traceback(co))
print(debug.traceback(co, "from 1", 1))
print(coroutine.resume(co))
print(debug.traceback(co))
print(debug.traceback(coroutine.running(), "main"))
print(coroutine.wrap(function() return debug.traceback("in a coroutine") end)())

-- getinfo gives a level's source, lines, kind, current line, upvalues, parameters, name, and tail
-- call, and its function; a function's own, with no current line or name; a native function's;
-- the main chunk's; the host's, at the main thread's last level; and nil past it.
local up = 1
local function sample(a, b, ...) local c = up; return debug.getinfo(1, "Slnutf") end
local t = sample(1, 2)
fields(t, ALL)
print(t.func == sample)
fields(debug.getinfo(sample), ALL)
sorted(debug.getinfo(sample, "L").activelines)
sorted(debug.getinfo(1, "L").activelines)
fields(debug.getinfo(print), ALL)
print(debug.getinfo(print, "L").activelines, debug.getinfo(print, "f").func == print)
fields(debug.getinfo(1), ALL)
fields(debug.getinfo(2, "Slnut"), ALL)
print(debug.getinfo(3), debug.getinfo(-1), debug.getinfo(50, "q"))
fields(debug.getinfo(1, ""), ALL)
fields(debug.getinfo(0, "Sn"), ALL)

-- 'n' names a function by how its caller called it: a global, a local, a method, a field, an
-- upvalue, a metamethod, or a for iterator; a function a native function called has no name.
local function whoami() local i = debug.getinfo(2, "n"); return tostring(i.namewhat) + ":" + tostring(i.name) end
_ENV.gfun = function() local r = whoami(); return r end
local lfun = gfun
local obj = {}
function obj.field() local r = whoami(); return r end
function obj:method() local r = whoami(); return r end
print(gfun(), lfun(), obj.field(), obj:method(), obj["field"]())
local viaup = function() local r = whoami(); return r end
local function callsup() local r = viaup(); return r end
print(callsup(), select(1, pcall(gfun)))
local meta = setmetatable({}, {__index = function(_, k) local r = whoami(); return r end, __add = function() local r = whoami(); return r end, __lt = function() return whoami() == "metamethod:lt" end, __call = function(self, a) local r = whoami(); return r end})
print(meta.x, meta + 1, meta < meta, meta(1))
for v in function(_, c) if c then return nil end; local r = whoami(); return r end do print(v) end

-- 't' tells a level that a tail call made, which has no name, and counts the arguments that
-- __call added.
local function tailee() local i = debug.getinfo(1, "tn"); return i end
local function tailer() return tailee() end
fields(tailer(), "istailcall extraargs namewhat name")
local callable = setmetatable({}, {__call = function(self, a) local i = debug.getinfo(1, "t"); return i.extraargs end})
print(callable(1), setmetatable({}, {__call = callable})(1))

-- getlocal numbers a level's active locals from 0, in the order they were declared, then the
-- registers above them as temporaries, and a negative number names an extra argument, -1 the
-- first; with a function, it names its parameters; setlocal sets one and returns its name.
local function peek(...) local out = {}; for _, n in ipairs({...}) do local name, value = debug.getlocal(2, n); out[#out] = tostring(name) + "=" + type(value) end; return table.concat(out, " ") end
local function locs(a, b, ...) local c = a + b; do local d = 1 end; print(peek(0, 1, 2, 3, 9, -1, -2, -3)) end
locs(1, 2, "x", true)
print((debug.getlocal(1, 0)), type(select(1, debug.getlocal(1, 0))))
show(debug.getlocal(locs, 0), debug.getlocal(locs, 1), debug.getlocal(locs, 2), debug.getlocal(print, 0))
local function setter() local x = 1; local y = 2; print(debug.setlocal(1, 1, 20), debug.setlocal(1, 9, 0), x, y) end
setter()
local cl = coroutine.create(function(a, b) local s = a + b; coroutine.yield(s); return s end)
coroutine.resume(cl, 3, 4)
show(debug.getlocal(cl, 1, 0))
show(debug.getlocal(cl, 1, 2))
print(debug.setlocal(cl, 1, 2, 100), coroutine.resume(cl))

-- getupvalue and setupvalue number a function's upvalues from 0; upvalueid is the same for two
-- functions that share an upvalue, and upvaluejoin makes them share one; a native function's
-- upvalues have empty names.
local u1, u2 = 10, 20
local function f1() return u1 + u2 end
local function f2() return u1 end
show(debug.getupvalue(f1, 0))
show(debug.getupvalue(f1, 1))
show(debug.getupvalue(f1, 2))
show(debug.setupvalue(f1, 1, 25), u2, f1())
show(debug.setupvalue(f1, 5, 0))
print(debug.upvalueid(f1, 0) == debug.upvalueid(f2, 0), debug.upvalueid(f1, 1) == debug.upvalueid(f2, 0), debug.upvalueid(f1, 5))
debug.upvaluejoin(f2, 0, f1, 1)
print(f2(), debug.upvalueid(f2, 0) == debug.upvalueid(f1, 1), debug.upvalueid(f2, 0) == debug.upvalueid(f1, 0))
local wrapped = coroutine.wrap(function() end)
print(select("#", debug.getupvalue(wrapped, 0)), select(0, debug.getupvalue(wrapped, 0)) == "", type(select(1, debug.getupvalue(wrapped, 0))))
print(debug.upvalueid(wrapped, 0) == debug.upvalueid(wrapped, 0), debug.upvalueid(wrapped, 1), debug.upvalueid(print, 0))
show(debug.getupvalue(print, 0))

-- sethook calls the hook with the event and, for a line, the line; the hook is a hook to its own
-- level, and level 2 is the function it runs for; gethook gives the hook, its mask, and its count.
local events = {}
local function hook(event, line) local n = debug.getinfo(2, "n"); events[#events] = event + " " + tostring(line) + " " + tostring(n.name) end
local function traced(a) local b = a + 1
  return b end
debug.sethook(hook, "crl")
local traced_result = traced(1)
debug.sethook()
print(table.concat(events, "; "))
debug.sethook(hook, "lc", 0)
print(debug.gethook() == hook, select(1, debug.gethook()))
debug.sethook(hook, "", 5)
print(debug.gethook() == hook, select(1, debug.gethook()))
debug.sethook()
show(debug.gethook())
local seen = {}
debug.sethook(function() local i = debug.getinfo(1, "n"); seen.name = i.namewhat + " " + i.name end, "c")
local _ = type(1)
debug.sethook()
print(seen.name)
local lines = {}
debug.sethook(function(e, l) lines[#lines] = tostring(l) end, "l")
local s = 0
for i = 0, 3 do
  s = s + i
end
if s < 0 then
  s = 0
end
debug.sethook()
print(table.concat(lines, " "))
local count = {n = 0}
debug.sethook(function(e) count.n = count.n + 1 end, "", 10)
for i = 0, 100 do local x = i end
debug.sethook()
print(count.n > 0)

-- A call's hook can read the arguments with getlocal from ftransfer, and a return's the results.
local moved = {}
local function rhook(event) local r = debug.getinfo(2, "r"); if r.ntransfer > 0 then moved[#moved] = event + " " + tostring(r.ntransfer) + " " + tostring(select(1, debug.getlocal(2, r.ftransfer))) end end
local function pair(a, b) return a * 2, b end
debug.sethook(rhook, "cr")
local p, q = pair(7, 8)
debug.sethook()
print(table.concat(moved, "; "))

-- A coroutine has a hook of its own, set through it; a coroutine made while a hook is set gets
-- its mask and count, but not its function.
local cohook = coroutine.create(function() local x = 1
  return x end)
debug.sethook(cohook, function(e, l) print("coroutine hook", e, l) end, "l")
print(debug.gethook())
print(coroutine.resume(cohook))
debug.sethook(function() end, "r", 3)
local made = coroutine.create(function() end)
debug.sethook()
show(debug.gethook(made))

-- getmetatable and setmetatable reach past __metatable, and set the metatable that every value of
-- a type shares; getregistry gives the registry, which holds the loaded modules.
local guarded = setmetatable({}, {__metatable = "locked"})
print(getmetatable(guarded), type(debug.getmetatable(guarded)), debug.getmetatable(1))
print(debug.setmetatable(guarded, nil) == guarded, getmetatable(guarded))
debug.setmetatable(10, {__index = {double = function(n) return n * 2 end}})
print((5):double(), debug.getmetatable(1.5) == debug.getmetatable(2))
debug.setmetatable(10, nil)
print(debug.getmetatable("s").__index == string, debug.setmetatable(nil, nil))
print(type(debug.getregistry()), debug.getregistry()._LOADED.string == string)

-- getuservalue gives fail for a value that isn't a userdata, and nil for a user value it doesn't
-- have, as for a number below the first; setuservalue gives fail for one it doesn't have.
show(debug.getuservalue(io.stdout))
show(debug.getuservalue({}))
show(debug.setuservalue(io.stdout, 1))
show(debug.getuservalue(io.stdout, -1))

-- A finalizer is a metamethod named __gc to the level it runs at.
setmetatable({}, {__gc = function() local i = debug.getinfo(1, "n"); print("finalizer", i.namewhat, i.name) end})
collectgarbage()

-- Each function checks its arguments as PUC-Rio's does.
print(pcall(debug.getinfo, 1, ">S"))
print(pcall(debug.getinfo, 1, "q"))
print(pcall(debug.getinfo))
print(pcall(debug.getinfo, "x"))
print(pcall(debug.getinfo, co, "x"))
print(pcall(debug.getlocal, 1))
print(pcall(debug.getlocal, 50, 0))
print(pcall(debug.getlocal, co, 50, 0))
print(pcall(debug.setlocal, 50, 0, 1))
print(pcall(debug.setlocal, 1, 0))
print(pcall(debug.getupvalue, 1, 0))
print(pcall(debug.getupvalue, f1))
print(pcall(debug.setupvalue, f1, 0))
print(pcall(debug.upvalueid, f1, "x"))
print(pcall(debug.upvalueid, {}, 0))
print(pcall(debug.upvaluejoin, f1, 5, f2, 0))
print(pcall(debug.upvaluejoin, f1, 0, f2, 5))
print(pcall(debug.upvaluejoin, wrapped, 0, f1, 0))
print(pcall(debug.upvaluejoin, f1, 0, wrapped, 0))
print(pcall(debug.sethook, print))
print(pcall(debug.sethook, 1, "c"))
print(pcall(debug.sethook, print, "c", "x"))
print(pcall(debug.setmetatable, 1))
print(pcall(debug.setmetatable, 1, 2))
print(pcall(debug.getmetatable))
print(pcall(debug.setuservalue, io.stdout))
print(pcall(debug.setuservalue, {}, 1))
print(pcall(debug.getuservalue, io.stdout, "x"))
print(pcall(debug.traceback, "m", "x"))
print(pcall(debug.traceback, co, "m", "x"))
print(pcall(debug.getlocal, "x", 0))
print(pcall(debug.setlocal, "x", 0, 1))
print(pcall(debug.setlocal, 1, "x", 1))
print(pcall(debug.setupvalue, f1, "x", 1))
print(pcall(debug.setupvalue, 1, 0, 1))
show(debug.setupvalue(f1, -1, 0))
print(pcall(debug.upvaluejoin, f1, "x", f2, 0))
print(pcall(debug.upvaluejoin, f1, 0, f2, "x"))
print(pcall(debug.setuservalue, io.stdout, 1, "x"))
show(debug.setuservalue(io.stdout, 1, -1))

-- A tail call's call hook runs as a tail call; a message handler's traceback names a function
-- that a native function called by where the loaded modules hold it.
local tails = {}
local function tailtarget() return 1 end
local function tailcaller() return tailtarget() end
debug.sethook(function(e) tails[#tails] = e end, "c")
tailcaller()
debug.sethook()
print(table.concat(tails, " "))
print(select(1, xpcall(error, debug.traceback, "boom")))
print(select(1, xpcall(string.rep, debug.traceback)))

-- From a coroutine, traceback, getlocal, setlocal, getinfo, and sethook reach the main thread's
-- levels, which start at the resume that waits; the running coroutine given as itself starts at
-- level 1. A suspended coroutine's hook runs when it resumes, and its locals can be read and set.
local main = coroutine.running()
local function holder()
  local here = 7
  local inside = coroutine.wrap(function()
    print(debug.traceback(main, "main"))
    print(debug.traceback(main, "main 1", 1))
    print(debug.traceback(coroutine.running(), "own"))
    print(debug.getlocal(main, 1, 0))
    print((debug.getlocal(main, 1, 1)))
    print(debug.setlocal(main, 1, 0, 8))
    print(debug.getinfo(main, 1, "nSl").currentline, debug.getinfo(main, 0, "S").what, debug.getinfo(coroutine.running(), 0, "n").name)
    debug.sethook(main, function() end, "l")
    print(debug.gethook(main) != nil, debug.gethook() == nil)
    debug.sethook(main)
  end)
  inside()
  print(here)
end
holder()
local hooked = {}
local suspended = coroutine.create(function(a)
  local b = a + 1
  coroutine.yield(b)
  return b
end)
debug.sethook(suspended, function(event, line) hooked[#hooked] = event + " " + tostring(line) end, "crl")
print(select(1, debug.gethook(suspended)))
print(coroutine.resume(suspended, 1))
print(debug.getlocal(suspended, 1, 0), debug.getlocal(suspended, 1, 1), debug.getlocal(suspended, 1, 2))
print(debug.setlocal(suspended, 1, 1, 40), debug.getinfo(suspended, 1, "l").currentline, debug.getinfo(suspended, 0, "n").name)
print(coroutine.resume(suspended))
print(table.concat(hooked, "; "))
print(debug.gethook(suspended) != nil)
debug.sethook(suspended)
print(debug.gethook(suspended))

-- setupvalue sets a native function's upvalue and returns its empty name, or nothing past its
-- last; the function goes on with the value set, here the coroutine it had.
show(debug.setupvalue(wrapped, 0, select(1, debug.getupvalue(wrapped, 0))), debug.setupvalue(wrapped, 1, 0), wrapped())
