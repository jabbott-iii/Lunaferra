-- The coroutine library: values passed both ways by resume and yield, generators made by wrap,
-- yields across pcall and metamethods, errors that end coroutines, close with pending <close>
-- variables, nested resumes, coroutines left suspended, and a coroutine that holds itself, which
-- only the loop collector frees.
local function gen(n) return coroutine.wrap(function() for i = 0, n do coroutine.yield(i, i * i) end end) end
local sum = 0
for i, sq in gen(20) do sum = sum + i + sq end
local co = coroutine.create(function(a, b) local c = coroutine.yield(a + b); local d, e = coroutine.yield(c * 2); return d, e, coroutine.running() end)
print(sum, coroutine.resume(co, 1, 2), coroutine.resume(co, 5), coroutine.resume(co, "x", "y"), coroutine.status(co))
local lazy = setmetatable({}, {__index = function(t, k) return coroutine.yield(k) end, __add = function(a, b) return coroutine.yield("add") end})
local across = coroutine.wrap(function() local ok, v = pcall(function() return lazy.key + lazy end); return ok, v, select("#", xpcall(coroutine.yield, print, 1, 2)) end)
print(across(), across(1), across(2), across(3, 4))
local closed = coroutine.create(function() local a <close> = setmetatable({}, {__close = function(_, e) print("close", e) end}); coroutine.yield(); error("never") end)
coroutine.resume(closed)
print(coroutine.close(closed), coroutine.status(closed), coroutine.resume(closed))
local bad = coroutine.wrap(function() local a <close> = setmetatable({}, {__close = function() error("in close") end}); error({}) end)
print(pcall(bad), pcall(bad), pcall(coroutine.wrap(function() error("x") end)))
local function nest(n) if n == 0 then return coroutine.isyieldable() end return select(1, coroutine.resume(coroutine.create(nest), n - 1)) end
print(nest(50), nest(250), coroutine.isyieldable(), coroutine.running())
local selfish
selfish = coroutine.create(function() local me = selfish; coroutine.yield(me) end)
coroutine.resume(selfish)
selfish = nil
local waiting = {}
for i = 0, 30 do waiting[i] = coroutine.create(function(t) t[#t] = coroutine.running(); coroutine.yield(t) end); coroutine.resume(waiting[i], waiting) end
waiting = nil
print(collectgarbage("count") > 0, pcall(coroutine.yield), pcall(coroutine.close, (coroutine.running())))
print(pcall(table.sort, {3, 1, 2}, function(a, b) coroutine.yield() end), coroutine.wrap(function() return coroutine.close() end)())
