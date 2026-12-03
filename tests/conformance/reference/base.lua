-- The Lua 5.5 twin of ../base.lua. It writes `..` for the script's `+` on strings, `^` for its
-- `**`, `for i = 1` for its 0-based loop, `i - 1` where it prints an index that counts from 0 in
-- the script, `at[1]` and `parts` from 1 for its `at[0]` and `parts` from 0, and `select(2, ...)`
-- for its 0-based `select(1, ...)`, so each line prints what the script's prints. Every value it prints is the
-- same in both languages, with the chunk name `base.lua` and the lines of this file, which keeps
-- the script's statements line for line. `cargo xtask record` runs this script on PUC-Rio Lua
-- 5.5.1 and saves what it prints to base.out.

local function show(...) print(select("#", ...), ...) end
local function kind(ok, value) print(ok, type(value)) end

-- assert returns its arguments, or raises its message.
show(assert(1, "unused", 3))
show(pcall(assert, false))
show(pcall(assert, nil, "message"))
show(pcall(assert, false, 42))
show(pcall(function() assert(false) end))
show(pcall(function() assert(nil, "custom") end))
show(pcall(assert, false, nil))
show(pcall(assert))

-- collectgarbage runs each option.
collectgarbage("incremental")
print(collectgarbage("generational"), collectgarbage("incremental"))
print(collectgarbage(), collectgarbage("collect"), type(collectgarbage("count")))
print(collectgarbage("stop"), collectgarbage("isrunning"))
print(collectgarbage("restart"), collectgarbage("isrunning"))
print(type(collectgarbage("step")), type(collectgarbage("step", 0)))
print(collectgarbage("param", "minormul"), collectgarbage("param", "stepmul"))
show(pcall(collectgarbage, "nonsense"))
show(pcall(collectgarbage, "param"))
show(pcall(collectgarbage, "param", "nonsense"))
show(pcall(collectgarbage, "param", "pause", "x"))
show(pcall(collectgarbage, "step", 1.5))
show(pcall(collectgarbage, "step", {}))

-- error raises its value, with the position of the level it names.
show(pcall(error, "plain"))
show(pcall(error, "no position", 0))
show(pcall(function() error("in a function") end))
show(pcall(function() error("level two", 2) end))
show(pcall(function() local function inner() error("the caller", 2) end inner() end))
show(pcall(error, 42))
show(pcall(error))
kind(pcall(error, {}))
show(pcall(error, "x", "y"))
show(pcall(error, "x", 1.5))

-- getmetatable and setmetatable.
local mt = {}
local object = setmetatable({}, mt)
print(getmetatable({}), getmetatable(object) == mt, setmetatable(object, nil) == object)
print(getmetatable(setmetatable({}, {__metatable = "locked"})))
print(getmetatable(setmetatable({}, {__metatable = false})))
show(pcall(getmetatable))
show(pcall(setmetatable, 1))
show(pcall(setmetatable, {}, 1))
show(pcall(setmetatable, {}))
show(pcall(setmetatable, setmetatable({}, {__metatable = 1}), {}))
show(pcall(function() setmetatable(setmetatable({}, {__metatable = 1}), nil) end))

-- ipairs goes through __index, and stops at the first nil.
for i, v in ipairs({10, 20, nil, 40}) do print(i - 1, v) end
local proxy = setmetatable({}, {__index = function(t, i) if i - 1 < 3 then return (i - 1) * 10 end end})
for i, v in ipairs(proxy) do print(i - 1, v) end
show(pcall(ipairs))
show(pcall(function() for i, v in ipairs(5) do end end))
show(pcall(ipairs({}), {}, "x"))

-- load compiles a string or the pieces a function returns.
show(load("return 1 + 1")())
show(load("syntax error here"))
show(load("x = ", "=named"))
show(load("return ...", "@file.lua")(1, 2))
local parts, at = {"return ", "40", " + 2"}, {0}
show(load(function() at[1] = at[1] + 1 return parts[at[1]], "ignored" end)())
print(type(load(function() return nil end)))
show(pcall(function() return load(function() return {} end) end))
show(pcall(function() return load(function() error("reader failed") end) end))
kind(select(2, pcall(function() return load(function() error({}) end) end)))
show(load("return 1", "=mode", "b"))
show(load("\27Lua", "=mode", "t"))
show(pcall(load, "return 1", "=mode", "B"))
show(pcall(load, nil))
show(pcall(load, {}))
show(load("return x", "=env", "t", {x = "from env"})())
show(pcall(load("return x", "=env", "t", nil)))
local deep = "return "
for i = 1, 300 do deep = deep .. "(" end
show(pcall(function() return load(deep) end))

-- next and pairs walk a table.
show(next({}))
show(next({a = 1}))
show(pcall(next, {}, "missing"))
show(pcall(next))
for k, v in pairs({a = 1}) do print(k, v) end
print(select("#", pairs({})), rawequal(pairs({}), next))
local custom = setmetatable({}, {__pairs = function(t) return function(_, k) if k == nil then return 1, "one" end end, t, nil end})
for k, v in pairs(custom) do print(k, v) end
show(pairs(setmetatable({}, {__pairs = function() return 1, 2, 3, 4, 5 end})))
show(pairs(setmetatable({}, {__pairs = function() return 1 end})))
show(pcall(pairs))
show(pcall(pairs, setmetatable({}, {__pairs = function() error("in pairs") end})))

-- pcall and xpcall.
show(pcall(function(...) return ... end, 1, 2))
show(pcall(pcall))
show(xpcall(function() error("boom") end, function(m) return "handled: " .. m end))
show(xpcall(function(a, b) return a + b end, print, 1, 2))
show(pcall(xpcall, print))
show(pcall(xpcall, print, 1))

-- print writes each value's text.
print()
print(nil, true, false, 1, 1.5, "s")
print(setmetatable({}, {__tostring = function() return "custom" end}))
print(setmetatable({}, {__tostring = function() return 42 end}))
show(pcall(print, setmetatable({}, {__tostring = function() return {} end})))
show(pcall(function() print(setmetatable({}, {__tostring = function() return true end})) end))
show(pcall(print, setmetatable({}, {__tostring = function() error("in tostring") end})))
show(pcall(print, "written", setmetatable({}, {__tostring = function() return {} end}))) print()

-- rawequal, rawlen, rawget, and rawset skip metamethods.
local same = setmetatable({}, {__eq = function() return true end})
print(rawequal(1, 1.0), rawequal("a", "a"), rawequal({}, {}), rawequal(same, setmetatable({}, getmetatable(same))))
show(pcall(rawequal))
show(pcall(rawequal, 1))
print(rawlen({1, 2, 3}), rawlen("abcd"), rawlen(setmetatable({}, {__len = function() return 99 end})))
show(pcall(rawlen, 5))
local indexed = setmetatable({}, {__index = function() return "via index" end})
print(rawget(indexed, "k"), indexed.k, rawget({k = "v"}, "k"), rawset({}, "k", "v").k)
show(pcall(rawget, 1))
show(pcall(rawget, {}))
show(pcall(rawset, {}, nil, 1))
show(pcall(rawset, {}, 1))
show(pcall(rawset, 1))
show(pcall(rawset, {}))

-- select counts its arguments, or returns them from a position.
print(select("#"), select("#", nil, nil), select("#x", 1))
print(select(2, "a", "b", "c"))
print(select(-1, "a", "b", "c"))
print(select(6, "a"))
show(pcall(select, -4, "a", "b", "c"))
show(pcall(select, "x"))
show(pcall(select))
show(pcall(select, 1.5))

-- tonumber reads numbers, and integers in a base.
print(tonumber(10), tonumber(1.5), tonumber("0x10"), tonumber("  12  "), tonumber("1e2"), tonumber("-0x1p4"))
print(tonumber("x"), tonumber(""), tonumber("1 2"), tonumber("inf"), tonumber(nil), tonumber({}), tonumber(true))
print(tonumber("ff", 16), tonumber("-zz", 36), tonumber(" 101 ", 2), tonumber("8", 8), tonumber("", 10), tonumber("1.5", 10))
print(tonumber("9223372036854775807"), tonumber("-9223372036854775808"), tonumber("9223372036854775808"))
print(tonumber("7fffffffffffffff", 16), tonumber("10000000000000000", 16))
show(pcall(tonumber))
show(pcall(tonumber, "10", 99))
show(pcall(tonumber, "10", 1))
show(pcall(tonumber, 10, 16))
show(pcall(tonumber, setmetatable({}, {__name = "Point"}), 10))
show(pcall(tonumber, "10", {}))

-- tostring and type.
print(tostring(nil), tostring(true), tostring(12), tostring(1.5), tostring("s"), tostring(-0.0), tostring(2.0 ^ 63))
print(tostring(setmetatable({}, {__name = "Point", __tostring = function() return "P" end})), type(tostring({})))
show(pcall(tostring))
print(type(nil), type(true), type(1), type("s"), type({}), type(print), type(type))
show(pcall(type))
print(_G._G == _G, _VERSION)

-- warn checks that each argument is a string.
show(warn("@off"))
show(pcall(warn))
show(pcall(warn, "a", {}))

-- An argument error names the function as its call names it.
show(pcall(function() local s = select s("x") end))
show(pcall(function() local t = {f = select} t.f("x") end))
show(pcall(function() local t = {f = select} t:f() end))
show(pcall(function() for k in next, 5 do end end))
show(pcall(function() return setmetatable({}, {__index = select}).k end))
show(pcall(function() return select("x") end))
