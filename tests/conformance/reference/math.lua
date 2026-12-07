-- The Lua 5.5 twin of ../math.lua. It draws each of the script's math.random(m, n) as
-- math.random(m, n - 1), which names the last integer the range covers, and each math.random(n)
-- that returns as math.random(n) - 1, so that each call draws the same numbers from the generator
-- and prints what the script's prints. It runs each numeric for over the same values, takes
-- select's arguments from 1, writes `~=` where the script writes `!=`, and joins strings with `..`
-- where the script joins them with `+`. It keeps the script's statements line for line, with the
-- chunk name `math.lua` and the lines of this file. `cargo xtask record` runs this script on
-- PUC-Rio Lua 5.5.1 and saves what it prints to math.out. The comments above each group of calls
-- are the script's, word for word, and say what the group checks. Like the script, it prints each
-- float with `%.12g`, passes no numeric string where a number goes, and no float with an integer
-- value where an integer goes, so PUC-Rio converts nothing that Lunaferra wouldn't (ADR-0023,
-- ADR-0024).

-- num writes an integer as tostring does, a NaN as nan, and any other float with %.12g, with
-- ".0" after one that looks like an integer, so integers and floats stay apart. put prints each
-- of its arguments through num, and show prints what pcall returned.
local function num(x)
  if math.type(x) ~= "float" then return tostring(x) end
  if x ~= x then return "nan" end
  local s = string.format("%.12g", x)
  if string.find(s, "[^-%d]") == nil then s = s .. ".0" end
  return s
end
local function put(...)
  local out = {}
  for i = 1, select("#", ...) do out[i] = num((select(i, ...))) end
  print(table.concat(out, "\t"))
end
local function show(ok, result) print(ok, result) end

-- The constants, and type, which tells an integer from a float and gives fail for anything else.
put(math.pi, math.huge, -math.huge, math.maxinteger, math.mininteger)
print(math.type(1), math.type(1.0), math.type(math.huge), math.type("1"), math.type(nil), math.type({}))
show(pcall(math.type))

-- abs keeps an integer an integer, so the smallest integer is its own absolute value.
put(math.abs(-3), math.abs(3), math.abs(0), math.abs(math.mininteger), math.abs(math.maxinteger))
put(math.abs(-2.5), math.abs(-0.0), math.abs(-math.huge))
show(pcall(math.abs))

-- floor and ceil return an integer when one holds the result, and a float otherwise.
put(math.floor(2.5), math.floor(-2.5), math.floor(7), math.floor(-0.0), math.floor(0.5))
put(math.ceil(2.5), math.ceil(-2.5), math.ceil(7), math.ceil(-0.5), math.ceil(-0.0))
put(math.floor(9223372036854775807.0), math.floor(-9223372036854775808.0), math.floor(1e300))
put(math.ceil(-9223372036854777856.0), math.floor(math.huge), math.ceil(-math.huge))
put(math.floor(math.huge - math.huge))
show(pcall(math.floor, {}))
show(pcall(math.ceil))

-- fmod rounds the quotient toward zero, as C's does: an integer for two integers, where 0 is an
-- error and -1 gives 0, and a float otherwise.
put(math.fmod(7, 3), math.fmod(-7, 3), math.fmod(7, -3), math.fmod(-7, -3), math.fmod(-6, 3))
put(math.fmod(math.mininteger, -1), math.fmod(math.maxinteger, -1), math.fmod(5, math.mininteger))
put(math.fmod(7.5, 2), math.fmod(-7.5, 2), math.fmod(7, 2.5), math.fmod(1, 0.0), math.fmod(1, math.huge))
put(math.fmod(math.huge, 1), math.fmod(-0.0, 1), math.fmod(5.25, -2))
show(pcall(math.fmod, 1, 0))
show(pcall(math.fmod, 1))
show(pcall(math.fmod, nil, 1))

-- modf splits a number into its whole part, rounded toward zero, as an integer when one holds it,
-- and its fraction, a float.
put(math.modf(3.7))
put(math.modf(-3.7))
put(math.modf(5))
put(math.modf(-0.5))
put(math.modf(math.huge))
put(math.modf(-math.huge))
put(math.modf(1e300))
put(math.modf(math.huge - math.huge))
show(pcall(math.modf))

-- tointeger gives an integer for an integer and for a float with an integer value, and fail for
-- anything else.
put(math.tointeger(3), math.tointeger(3.0), math.tointeger(-0.0), math.tointeger(3.5))
put(math.tointeger(9223372036854775808.0), math.tointeger(-9223372036854775808.0))
put(math.tointeger(math.huge), math.tointeger(math.huge - math.huge), math.tointeger({}))
show(pcall(math.tointeger))

-- ult compares two integers as numbers without a sign.
print(math.ult(1, 2), math.ult(2, 1), math.ult(-1, 2), math.ult(2, -1), math.ult(5, 5))
print(math.ult(math.maxinteger, math.mininteger), math.ult(0, -1))
show(pcall(math.ult, 1))
show(pcall(math.ult, 1, 1.5))

-- The functions of floats take integers too, and return floats.
put(math.sqrt(4), math.sqrt(2), math.sqrt(-0.0), math.sqrt(math.huge), math.sqrt(-1))
put(math.sin(0), math.sin(1), math.sin(-0.5), math.sin(math.pi), math.sin(1e22))
put(math.cos(0), math.cos(1), math.cos(math.pi), math.cos(-3), math.cos(math.huge))
put(math.tan(0), math.tan(1), math.tan(-1.5), math.tan(math.pi / 4))
put(math.asin(0), math.asin(0.5), math.asin(1), math.asin(-1), math.asin(2))
put(math.acos(1), math.acos(0.5), math.acos(0), math.acos(-1), math.acos(-2))
put(math.atan(0), math.atan(1), math.atan(-1), math.atan(math.huge), math.atan(-math.huge))
put(math.atan(1, -1), math.atan(-1, -1), math.atan(0, -1), math.atan(-0.0, -1), math.atan(1, 0))
put(math.atan(0.0, 0.0), math.atan(-0.0, 0.0), math.atan(1, nil), math.atan(3, 4))
put(math.exp(0), math.exp(1), math.exp(-1), math.exp(710), math.exp(-math.huge))
put(math.log(1), math.log(math.exp(2)), math.log(0), math.log(-1), math.log(math.huge))
put(math.log(8, 2), math.log(1024, 2), math.log(100, 10), math.log(1000, 10), math.log(27, 3))
put(math.log(2, nil), math.log(0.5, 2), math.log(7, 7), math.log(1, 1), math.log(10, 0.1))
put(math.deg(math.pi), math.deg(1), math.deg(-0.5), math.rad(180), math.rad(1), math.rad(-90))
show(pcall(math.sin))
show(pcall(math.log, 1, {}))
show(pcall(math.atan, 1, true))

-- frexp splits a float into a fraction from 0.5 up to 1 and a power of two; ldexp multiplies a
-- number by a power of two, rounding once.
put(math.frexp(8))
put(math.frexp(-0.75))
put(math.frexp(1))
put(math.frexp(0))
put(math.frexp(-0.0))
put(math.frexp(math.huge))
put(math.frexp(5e-324))
put(math.frexp(1.7976931348623157e308))
put(math.ldexp(0.5, 4), math.ldexp(1, -1074), math.ldexp(1, 1023), math.ldexp(1, 1024), math.ldexp(-3, 2))
put(math.ldexp(1, -1075), math.ldexp(3, -1075), math.ldexp(1, -1080), math.ldexp(0.75, -1073))
put(math.ldexp(5e-324, 2097), math.ldexp(5e-324, 3000), math.ldexp(1.5, -2000), math.ldexp(0, 5000))
put(math.ldexp(1, 4294967297), math.ldexp(1, math.mininteger), math.ldexp(-0.0, 3))
show(pcall(math.frexp))
show(pcall(math.ldexp, 1))
show(pcall(math.ldexp, 1, 0.5))

-- min and max compare as `<` does, keeping the first of equal values: numbers of either type,
-- strings, and values with __lt, and they raise what `<` raises for values it can't compare.
put(math.max(1, 2, 3), math.max(3, 2, 1), math.max(2, 2.0), math.max(2.0, 2), math.max(-1, 2.5))
put(math.min(1, 2, 3), math.min(3, 2, 1), math.min(2, 2.0), math.min(2.0, 2), math.min(-1, -2.5))
put(math.max(7), math.min(7.5), math.max(math.mininteger, -math.huge), math.min(math.maxinteger, math.huge))
print(math.max("a", "b", "ab"), math.min("a", "b", "ab"))
local mt = {__lt = function(a, b) return a.n < b.n end}
local one, two = setmetatable({n = 1}, mt), setmetatable({n = 2}, mt)
print(math.max(one, two) == two, math.min(one, two) == one, math.max(two, one) == two)
show(pcall(math.max))
show(pcall(math.min))
show(pcall(math.max, 1, {}))
show(pcall(math.min, 1, "a"))
show(pcall(math.max, {}, {}))

-- randomseed returns its two seeds, and random draws PUC-Rio's numbers after it.
put(math.randomseed(42))
for _ = 1, 10 do print(math.random(1, 100)) end
put(math.random(0), math.random(6) - 1, math.random(-3, 2), math.random())
put(math.random(1) - 1, math.random(5, 5), math.random(math.mininteger, math.maxinteger - 1))
put(math.random(math.maxinteger) - 1, math.random(math.mininteger, math.mininteger))
put(math.randomseed(-1, 7))
put(math.random(0), math.random(), math.random(1000000) - 1)
put(math.randomseed(0))
put(math.random(0), math.random(0))

-- A call that fails still draws a number first, as each of these errors does.
put(math.randomseed(7))
show(pcall(math.random, 2, 1))
show(pcall(math.random, 1, 2, 3))
show(pcall(math.random, 1.5))
show(pcall(math.random, -5))
show(pcall(math.random, nil))
put(math.random(0))
show(pcall(math.randomseed, 1.5))
show(pcall(math.randomseed, nil))
show(pcall(math.randomseed, 1, {}))

-- randomseed without arguments picks seeds of its own, which this script doesn't print.
local n1, n2 = math.randomseed()
print(math.type(n1), math.type(n2), select("#", math.randomseed()))
