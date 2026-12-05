-- The loop collector and finalizers: loops of garbage, finalizers that run, raise errors, and
-- bring their tables back, weak tables of each mode, and each option of `collectgarbage`.
local saved = []
local gc = {__gc = function(o) nonlocal saved saved = saved + [o] end}
for i = 0, 30 do
  local t = setmetatable({}, gc)
  t.self = t
  local u = {t}
  u.u = u
end
local weak = {}
for mode in ["k", "v", "kv"] do
  weak[mode] = setmetatable({}, {__mode = mode})
  weak[mode][{}] = {}
  weak[mode][0] = {}
end
setmetatable({}, {__gc = function(o) error("in __gc") end})
collectgarbage("stop")
for i = 0, 20 do local t = {} t[t] = t end
print(collectgarbage("isrunning"), collectgarbage("restart"), collectgarbage("step"))
print(collectgarbage(), type(collectgarbage("count")), #saved)
print(collectgarbage("generational"), collectgarbage("incremental"), collectgarbage("step", 0))
print(collectgarbage("param", "pause", 100), collectgarbage("param", "stepmul"))
local eph = setmetatable({}, {__mode = "k"})
local key = {}
eph[key] = {key}
key = nil
saved = nil
collectgarbage("collect")
print(next(eph), next(weak.kv))
print("done")
