-- The math library: each function, integers kept as integers, floats at their edges, min and max
-- by <, __lt, and strings, random's ranges from 0, seeds from a script and from the state, and the
-- errors of bad arguments, empty ranges, and comparisons, caught by `pcall`.
print(math.pi, math.huge, math.maxinteger, math.mininteger, math.type(1), math.type(1.0), math.type("1"))
print(math.abs(math.mininteger), math.abs(-2.5), math.floor(-2.5), math.ceil(2.5), math.floor(1e300))
print(math.fmod(-7, 3), math.fmod(math.mininteger, -1), math.fmod(7.5, -2), math.fmod(1, 0.0))
print(math.modf(-3.7), math.modf(5), math.modf(math.huge), math.tointeger(3.0), math.tointeger("8"))
print(math.ult(-1, 2), math.sqrt(2), math.sin(1e22), math.cos(-3), math.tan(1), math.asin(2))
print(math.acos(0.5), math.atan(1, -1), math.atan(-0.0, -1), math.exp(710), math.log(0))
print(math.log(8, 2), math.log(1000, 10), math.log(27, 3), math.deg(math.pi), math.rad(-90))
print(math.frexp(5e-324), math.frexp(-0.0), math.ldexp(3, -1075), math.ldexp(1, 4294967297))
print(math.ldexp(5e-324, 3000), math.ldexp(1.5, -2000), math.ldexp(1, math.mininteger))
local mt = {__lt = function(a, b) return a.n < b.n end}
local a, b = setmetatable({n = 1}, mt), setmetatable({n = 2}, mt)
print(math.max(a, b) == b, math.min(3, 2.0, 2), math.max("a", "b"), math.min(1, 2, 3, 4, 5, 6, 7))
print(math.randomseed(42), math.random(1, 101), math.random(6), math.random(0), math.random())
print(math.random(math.mininteger, math.maxinteger), math.random(1), math.randomseed())
local seen = {}
for _ = 0, 200 do seen[math.random(3)] = true end
print(seen[0], seen[2], seen[3])
for _, f in ipairs({math.sin, math.floor, math.fmod, math.ldexp, math.log, math.ult, math.frexp}) do
  print(pcall(f), pcall(f, "1"), pcall(f, 1, {}), pcall(f, 1.5, 0.5))
end
print(pcall(math.fmod, 1, 0), pcall(math.max), pcall(math.min, 1, {}), pcall(math.max, {}, {}))
print(pcall(math.random, 2, 2), pcall(math.random, 1, 2, 3), pcall(math.random, 1.5))
print(pcall(math.random, "3"), pcall(math.randomseed, 1.0), pcall(math.type), pcall(math.tointeger))
