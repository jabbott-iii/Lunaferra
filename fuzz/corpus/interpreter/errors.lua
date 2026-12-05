-- Errors and protected calls: error values of each type, `pcall` and `xpcall` with message
-- handlers, errors in a handler, a metamethod, and a `__close`, and native calls nested past their
-- limit of 200.
local function fail(v) error(v) end
local caught = []
for v in [false, 0, 1.5, "s", {}, [1], (1,), fail] do
  caught = caught + [select(2, pcall(fail, v))]
end
print(#caught, pcall(fail), pcall(error, "level", 2), pcall(nil))
print(xpcall(fail, function(m) return "handled: " + m end, "boom"))
print(xpcall(fail, function(m) error("again") end, "boom"))
print(pcall(function() return 1 // 0 end), pcall(function() return 1 % 0 end))
print(pcall(function() return {} < {} end), pcall(function() return #nil end))
local closed = []
print(pcall(function()
  local c <close> = setmetatable({}, {__close = function(o, e) nonlocal closed closed = closed + [e] end})
  local d <close> = setmetatable({}, {__close = function(o, e) error("in close") end})
  error("body")
end), #closed)
local t = setmetatable({}, {__index = function(t, k) error("no " + k) end})
print(pcall(function() return t.x end))
local function nest() return pcall(nest) end
print(select("#", nest()), select(-1, nest()))
print(select(-1, pcall(string)), select("#", pcall(select, -1)))
print("done")
