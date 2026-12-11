-- The debug library: tracebacks and getinfo of each level, of a coroutine, and of functions;
-- locals and upvalues read, set, and joined; hooks on calls, returns, lines, and counts, in the
-- running thread and a coroutine, which raise, set another hook, and inspect their levels;
-- metatables past __metatable; and the errors of bad levels, options, and upvalues.
local function inner(a, ...) local x = a return debug.traceback("t", 1), debug.getinfo(1, "SlutnrLf"), debug.getlocal(1, -1), debug.getlocal(1, 0) end
print(inner(1, 2, 3))
print(xpcall(function() error({}) end, function(e) return debug.traceback(e) end), xpcall(error, debug.traceback, "m"))
local co = coroutine.create(function(v) local w = v coroutine.yield(debug.getinfo(1, "l").currentline) error("end") end)
print(coroutine.resume(co, 5), debug.traceback(co), debug.getlocal(co, 1, 0), debug.setlocal(co, 1, 1, 9), debug.getinfo(co, 0, "n"))
print(coroutine.resume(co), debug.traceback(co, "dead", 0), debug.getinfo(co, 1, "Sl"))
local up = 1
local function f() nonlocal up up = up + 1 return up end
local function g() return up end
print(debug.getupvalue(f, 0), debug.setupvalue(f, 0, 10), f(), debug.upvalueid(f, 0) == debug.upvalueid(g, 0), debug.upvalueid(f, 5))
debug.upvaluejoin(f, 0, g, 0) print(pcall(debug.upvaluejoin, f, 1, g, 0), pcall(debug.upvaluejoin, print, 0, g, 0))
local seen = {n = 0}
debug.sethook(function(event, line) seen.n = seen.n + 1 if seen.n % 7 == 0 then local i = debug.getinfo(2, "nSlr") seen[event] = i and i.currentline end if seen.n == 50 then error("hook") end end, "crl", 3)
print(pcall(function() for i = 0, 100 do f() end end), debug.gethook())
debug.sethook()
print(seen.n, seen.call, seen.line, seen.count, debug.gethook())
local hooked = coroutine.create(function() for i = 0, 5 do coroutine.yield(i) end end)
debug.sethook(hooked, function() debug.sethook(hooked, print, "c") end, "l")
print(coroutine.resume(hooked), coroutine.resume(hooked), debug.gethook(hooked))
local guarded = setmetatable({}, {__metatable = "no"})
print(debug.getmetatable(guarded).__metatable, debug.setmetatable(guarded, nil), getmetatable(guarded), debug.setmetatable(1, {__index = {double = function(n) return n * 2 end}}), (4):double())
debug.setmetatable(1, nil)
print(pcall(debug.getinfo, 1, ">"), pcall(debug.getinfo, 1, "q"), debug.getinfo(100), pcall(debug.getlocal, 100, 0), pcall(debug.sethook, print, 1), debug.getregistry() != nil)
local function deep(n) if n == 0 then return debug.traceback("deep", 1) end local t = deep(n - 1) return t end
print(#deep(60), debug.traceback(12), debug.traceback(nil, 2), debug.getuservalue(io.stdout), debug.setuservalue(io.stdout, 1))
