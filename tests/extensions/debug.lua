-- Where the debug library differs from PUC-Rio's on purpose (ADR-0072): a hook's ftransfer counts
-- locals from 0, as debug.getlocal does (ADR-0024); debug.upvalueid gives an integer, an object
-- ID, where PUC-Rio gives a light userdata (ADR-0019); debug.traceback returns a number as its
-- message untouched, as it does any value that isn't a string, since no number stands in for a
-- string (ADR-0023); the hook function stays in its thread, so the registry has no _HOOKKEY; the
-- host's level, the main thread's last, has no function; the metamethods and the function-wide
-- locals that Lunaferra adds have names and values as the ones Lua has do, and the mark that makes
-- a function-wide local unassigned puts the function's first line among its active lines; and
-- getinfo's options must be a string. Lua 5.5 has no counterpart to compare with, so debug.out
-- holds the output written from the standard library spec's debug section, which the conformance
-- runner compares with what this script prints.

-- show prints how many values it gets and what they are.
local function show(...) print(select("#", ...), ...) end

-- A call's hook finds the arguments from local 0, and a return's the results where they lie.
local moved = {}
local function hook(event) local r = debug.getinfo(2, "r"); if r.ntransfer > 0 then moved[#moved] = f"{event} {r.ftransfer} {r.ntransfer} {select(1, debug.getlocal(2, r.ftransfer))}" end end
local function pair(a, b) return a * 2, b end
debug.sethook(hook, "cr")
local p, q = pair(7, 8)
debug.sethook()
print(table.concat(moved, "; "))

-- An upvalue's ID is an integer, shared by the functions that share the upvalue; a native
-- function's upvalue has one too.
local shared = 1
local function one() return shared end
local function two() return shared end
print(math.type(debug.upvalueid(one, 0)), debug.upvalueid(one, 0) == debug.upvalueid(two, 0))
local wrapped = coroutine.wrap(function() end)
print(math.type(debug.upvalueid(wrapped, 0)), debug.upvalueid(wrapped, 0) == debug.upvalueid(one, 0))

-- A number as traceback's message comes back untouched, as a table does.
print(math.type(debug.traceback(12)), debug.traceback(1.5), math.type(debug.traceback(coroutine.create(print), 3)))

-- The registry holds no hook, and the host's level has no function.
debug.sethook(function() end, "", 1000000)
print(debug.getregistry()._HOOKKEY, debug.gethook() != nil)
debug.sethook()
local host = debug.getinfo(2, "Sf")
print(host.what, host.short_src, host.func)

-- __contains and __bool, which Lunaferra adds, are metamethods to the functions they call.
local function whoami() local i = debug.getinfo(2, "n"); return f"{i.namewhat}:{i.name}" end
local names = {}
local box = setmetatable({}, {__contains = function() names[#names] = whoami(); return true end, __bool = function() names[#names] = whoami(); return false end})
local found = 1 in box
if box then names[#names] = "truthy" end
print(table.concat(names, " "))

-- A function-wide local is a local from the function's start, and reads as nil until the function
-- assigns it.
local function late() local before = {debug.getlocal(1, 0)}; total = 5; local after = {debug.getlocal(1, 0)}; return before, after end
local before, after = late()
print(before[0], before[1], after[0], after[1])

-- Read as an upvalue, a function-wide local is nil until the function assigns it too; and the
-- instruction that marks it unassigned runs on the function's first line, which is then one of
-- its active lines.
local function wide()
  local function reads() return count end
  local name, value = debug.getupvalue(reads, 0)
  count = 5
  return f"{name} {value}"
end
print(wide())
local function marked()
  local x = 1
  sum = x
end
local active = {}
for line in pairs(debug.getinfo(marked, "L").activelines) do active[#active] = line end
table.sort(active)
print(table.unpack(active))

-- getinfo's options are a string, which no number stands in for.
print(pcall(debug.getinfo, 1, 5))
