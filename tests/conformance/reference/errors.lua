-- The Lua 5.5 twin of ../errors.lua. It writes `..` for the script's `+` on strings, `^` for its
-- `**`, `#log + 1` and `for i = 1` for its 0-based `#log` and `for i = 0`, and `a[1]` for its
-- `a[0]`, which reads the element with a constant integer key in both. Every value it prints is
-- the same in both languages: it prints the error messages that `pcall` and `xpcall` catch, with
-- the chunk name `errors.lua` and the lines of this file, which the script keeps statement for
-- statement, and the type of an error value that is a table, never the table. `cargo xtask record`
-- runs this script on PUC-Rio Lua 5.5.1 and saves what it prints to errors.out. Its header has as
-- many lines as the script's, so each statement stays on the same line in both.

local function show(...) print(select("#", ...), ...) end
local function with(mt) return setmetatable({}, mt) end

-- A runtime error names the variable that holds the value at fault, as the bytecode shows it.
local up
show(pcall(function() return undefined.field end))
show(pcall(function() local t; return t.field end))
show(pcall(function() local t = {}; return t.a.b end))
show(pcall(function() return up.z end))
show(pcall(function() undefinedfunction() end))
show(pcall(function() local o = {}; o:draw() end))
show(pcall(function() local o = {}; o.draw() end))
show(pcall(function() local s = "str"; s() end))
show(pcall(function() ("lit")() end))
show(pcall(function() return up() end))
show(pcall(function() local a = {}; return a[1].x end))
show(pcall(function() local a, k = {}, "key"; a[k]() end))
show(pcall(function() local a = {}; a["lit"]() end))
show(pcall(function() local a = {}; a.b.c.d = 1 end))
show(pcall(function() undefined.y = 1 end))

-- An operator names the operand at fault when a register holds it.
show(pcall(function() local a; return a + 1 end))
show(pcall(function() return nil + 1 end))
show(pcall(function() local t = {x = {}}; return t.x * 2 end))
show(pcall(function() local a; return -a end))
show(pcall(function() local n = 5; return #n end))
show(pcall(function() local t = {}; return t | 1 end))
show(pcall(function() local f = 1.5; return f | 1 end))
show(pcall(function() local g = {}; return 2 ^ g end))
show(pcall(function() local n, s = 1, "x"; return n < s end))
show(pcall(function() local t = {}; return t < t end))
show(pcall(function() local z = 0; return 1 // z end))
show(pcall(function() local z = 0; return 1 % z end))
show(pcall(function() local t = {}; t[nil] = 1 end))
show(pcall(function() local inf = 1e308 * 10; local t = {}; t[inf - inf] = 1 end))
show(pcall(function() for i = 1, "x" do end end))
show(pcall(function() for i = 1, 10, 0 do end end))
show(pcall(function() for x in 5 do end end))
show(pcall(function() local c <close> = 42 end))
show(pcall(function() local function f(...t) t.n = "x"; return ... end return f(1) end))

-- A metamethod that isn't a function is named when it is called, and not when it is indexed.
show(pcall(function() return with({__add = 5}) + 1 end))
show(pcall(function() return with({__index = 7}).x end))
show(pcall(function() with({__newindex = 7}).x = 1 end))
show(pcall(function() local t = with({__call = 7}); t() end))
show(pcall(function() return #with({__len = 7}) end))
show(pcall(function() local t = with({__lt = 7}); return t < t end))
show(pcall(function() return -with({__unm = 7}) end))
show(pcall(function() return with({__eq = 7}) == {} end))
show(pcall(function() local c <close> = with({__close = 7}) end))

-- `error` raises any value; a string gets the position of the function at its level, 1 by default.
show(pcall(error))
show(pcall(error, nil))
show(pcall(error, "msg"))
show(pcall(error, "msg", 0))
show(pcall(error, "msg", 2))
show(pcall(function() error("level 1") end))
show(pcall(function() error("level 2", 2) end))
local function outer() local function inner() error("deep", 2) end inner() end
show(pcall(outer))
show(pcall(function() error(42) end))
show(pcall(function() error() end))
local ok, e = pcall(error, {code = 7})
print(ok, type(e), e.code)
local lookup = with({__index = function(t, k) error("no field " .. k, 2) end})
show(pcall(function() return lookup.foo end))

-- `pcall` returns `true` and every result, and catches what the call of a non-function raises.
show(pcall(function() return 1, 2, 3 end))
show(select("#", pcall(function() end)))
show(pcall(42))
show(pcall(pcall, error, "x"))

-- A message handler runs where the error was raised; an error in it calls it again.
show(xpcall(function() error("boom") end, function(m) return "handled: " .. m end))
show(xpcall(function() local x; x() end, function(m) return "H:" .. m end))
show(xpcall(function() error("boom") end, function(m) error("again") end))
local state = {calls = 0}
show(xpcall(function() error("boom") end, function(m) state.calls = state.calls + 1; if state.calls == 1 then error("again") end return "ok: " .. m end))
show(xpcall(error, function(m) return type(m) end))
show(xpcall(error, function(m) return nil end))
show(xpcall(function(a, b) return a + b end, print, 3, 4))

-- `__close` gets the error's value when an error leaves its block, the last opened first, and an
-- error in a `__close` replaces the error, in the block that returns too.
local function closer(log, name) return with({__close = function(v, e) log[#log + 1] = name .. "=" .. tostring(e) end}) end
local function joined(log) local text = ""; for i = 1, #log do text = text .. " " .. log[i] end return text end
local log1 = {}
show(pcall(function() local a <close> = closer(log1, "a"); local b <close> = closer(log1, "b"); error("E") end))
print(joined(log1))
local log2 = {}
show(pcall(function() local a <close> = closer(log2, "a"); local b <close> = with({__close = function() error("in close") end}); error("E") end))
print(joined(log2))
local log3 = {}
show(pcall(function() local a <close> = closer(log3, "a"); local b <close> = with({__close = function() error("in close") end}); return 1 end))
print(joined(log3))
local log4 = {}
local function deep(n) if n == 0 then error("bottom") end local c <close> = closer(log4, tostring(n)); deep(n - 1) end
show(pcall(deep, 3))
print(joined(log4))
local log5 = {}
show(xpcall(function() local c <close> = closer(log5, "c"); error("E") end, function(m) log5[#log5 + 1] = "handler"; return "H(" .. m .. ")" end))
print(joined(log5))
show(pcall(function() local c <close> = with({__close = 7}); error("E") end))

-- The limits: a stack of 1,000,000 slots, and 200 nested C calls, which each `pcall` counts as.
local function recurse() return 1 + recurse() end
show(pcall(recurse))
show(xpcall(recurse, function(m) return "H:" .. m end))
show(xpcall(recurse, function(m) return recurse() end))
local function nest() local ok, e = pcall(nest); if not ok then error(e, 0) end end
show(pcall(nest))

-- A protected call takes its arguments where they lie, so it takes as many as the stack holds.
local many = {}
for i = 1, 900000 do many[i] = i end
show(pcall(select, "#", table.unpack(many)))
show(xpcall(select, print, "#", table.unpack(many)))

-- A local function that calls itself names itself as an upvalue, as its own name is one to it.
local function selfish(n) if n == 0 then return selfish.field end; local r = selfish(n - 1); return r end
show(pcall(selfish, 1))
local function selfsum(n) if n == 0 then return selfsum + 1 end; local r = selfsum(n - 1); return r end
show(pcall(selfsum, 1))
