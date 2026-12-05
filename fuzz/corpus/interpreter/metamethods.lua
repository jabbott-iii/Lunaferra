-- Metamethods: each arithmetic, bitwise, and comparison event, `__index` and `__newindex` as
-- tables and as functions, `__call`, `__len`, `__contains`, `__bool`, `__eq` between collections'
-- elements, `__tostring`, and `__name`.
local mt = {}
for name in ["__add", "__sub", "__mul", "__div", "__mod", "__pow", "__unm", "__idiv", "__band",
             "__bor", "__bxor", "__shl", "__shr", "__bnot"] do
  mt[name] = function(a, b) return name end
end
mt.__eq = function(a, b) return 1 end
mt.__lt = function(a, b) return "" end
mt.__le = function(a, b) return [] end
mt.__len = function(a) return 7 end
mt.__call = function(self, ...) return select("#", ...) end
mt.__contains = function(self, k) return k end
mt.__bool = function(self) return false end
mt.__tostring = function(self) return "object" end
mt.__name = "Thing"
local a, b = setmetatable({}, mt), setmetatable({}, mt)
print(a + 1, 2 - a, a * a, a / 0, a % a, a ** 2, -a, a // 1, a & 1, 1 | a, a ^ a, a << 1, a >> 1, ~a)
print(a == b, a != b, a < b, a <= b, a > b, a >= b, #a, a(1, 2, nil), 0 in a, 1 not in a)
print(a if a else "false", not a, tostring(a), [a] == [b], (a, 1) < (b, 2), [a] <= [b])
local proxy = setmetatable({}, {__index = {x = 1}, __newindex = function(t, k, v) rawset(t, k, v + 1) end})
proxy.y = 1
print(proxy.x, proxy.y, rawget(proxy, "x"), rawlen(proxy), rawequal(proxy, proxy))
local chain = {}
for i = 0, 50 do chain = setmetatable({}, {__index = chain}) end
print(chain.missing, getmetatable(chain) != nil, getmetatable(setmetatable({}, {__metatable = 1})))
print("done")
