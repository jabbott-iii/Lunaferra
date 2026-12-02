-- Metamethods, as far as Lunaferra shares them with Lua 5.5: `__index` and `__newindex` through
-- tables and functions, `__call`, the arithmetic and bitwise events, `__unm`, `__bnot`, `__len`,
-- `__eq`, `__lt`, `__le`, `__close`, and `__gc` and `__mode` observed after `collectgarbage()`.
-- The conformance runner (M2.14) will compare what this script prints with
-- reference/metamethods.out, which PUC-Rio Lua 5.5.1 printed for its twin,
-- reference/metamethods.lua. Until then, `crates/vm/tests/scripts.rs` runs it through the VM, with
-- test-written `setmetatable`, `getmetatable`, `rawget`, `rawset`, `rawequal`, `rawlen`, `next`,
-- `type`, and a `collectgarbage` that only lets the finalizers that wait run (ADR-0048).

-- `__index`: a table, a chain of tables, and a function; `rawget` skips them.
local Base = {kind = "base"}
function Base.greet(self) return "hello from " + self.name end
local Middle = setmetatable({level = 2}, {__index = Base})
local object = setmetatable({name = "object"}, {__index = Middle})
print(object.name, object.level, object.kind, object:greet(), object.missing)
print(rawget(object, "kind"), rawget(object, "name"), getmetatable(object).__index == Middle)
local computed = setmetatable({}, {__index = function(t, key) return key + "!" end})
print(computed.hey, computed["you"], rawget(computed, "hey"))

-- `__newindex`: a function sees each new key, a key already present is set in place, and a table
-- receives the assignment instead; `rawset` skips them.
local stats = {calls = 0}
local watched = setmetatable({present = 1}, {__newindex = function(t, key, value)
  stats.calls = stats.calls + 1
  rawset(t, key, value * 10)
end})
watched.present = 2
watched.fresh = 3
watched.fresh = 4
print(watched.present, watched.fresh, stats.calls)
local store = {}
local proxy = setmetatable({}, {__newindex = store})
proxy.a = 1
rawset(proxy, "b", 2)
print(rawget(proxy, "a"), store.a, rawget(proxy, "b"), store.b)

-- `__call`: the object comes first, then the arguments, and every result returns; an object whose
-- `__call` is another object goes through both.
local function name_of(v) return v.name if type(v) == "table" else v end
local tag = setmetatable({name = "tag"}, {__call = function(self, a, b) return self.name, name_of(a), b end})
print(tag(1, "two"))
local outer = setmetatable({name = "outer"}, {__call = tag})
print(outer(5))
local function tail(x) return tag(x, "tail") end
print(tail(7))

-- Arithmetic, from either side: the left operand's metamethod first, then the right one's.
local function number_of(v) return v if type(v) == "number" else v.n end
local Num = {}
local function num(n) return setmetatable({n = n}, Num) end
Num.__add = function(a, b) return num(number_of(a) + number_of(b)) end
Num.__sub = function(a, b) return num(number_of(a) - number_of(b)) end
Num.__mul = function(a, b) return num(number_of(a) * number_of(b)) end
Num.__div = function(a, b) return num(number_of(a) / number_of(b)) end
Num.__mod = function(a, b) return num(number_of(a) % number_of(b)) end
Num.__pow = function(a, b) return num(number_of(a) ** number_of(b)) end
Num.__idiv = function(a, b) return num(number_of(a) // number_of(b)) end
Num.__unm = function(a, b) stats.unm = rawequal(a, b) return num(-a.n) end
print((num(6) + 2).n, (2 + num(6)).n, (num(6) - num(2)).n, (num(6) * 2).n, (6 / num(4)).n)
print((num(7) % 3).n, (num(2.0) ** 3).n, (7 // num(2)).n, (-num(5)).n, stats.unm)

-- Bitwise, from either side, and `~` with its operand twice.
local Bits = {}
local function bits(n) return setmetatable({n = n}, Bits) end
Bits.__band = function(a, b) return number_of(a) & number_of(b) end
Bits.__bor = function(a, b) return number_of(a) | number_of(b) end
Bits.__bxor = function(a, b) return number_of(a) ^ number_of(b) end
Bits.__shl = function(a, b) return number_of(a) << number_of(b) end
Bits.__shr = function(a, b) return number_of(a) >> number_of(b) end
Bits.__bnot = function(a, b) stats.bnot = rawequal(a, b) return ~a.n end
print(bits(12) & 10, 12 | bits(3), bits(12) ^ bits(10), bits(1) << 4, 256 >> bits(4), ~bits(0))
print(stats.bnot)

-- `__len`, with its operand twice; a table without one gives its border.
local sized = setmetatable({}, {__len = function(a, b) stats.len = rawequal(a, b) return 42 end})
print(#sized, stats.len, #setmetatable({1, 2, 3}, {}), rawlen(sized))

-- `__eq` between two tables, from the first that has one; the same table needs none.
local Eq = {__eq = function(a, b) return a.id == b.id end}
local left, right = setmetatable({id = 1}, Eq), setmetatable({id = 1}, Eq)
local plain = {id = 1}
print(left == right, left != right, left == plain, plain == left, left == left, rawequal(left, right))

-- `__lt` and `__le`, with `>` and `>=` swapping the operands, and against a number.
local Ord = {}
Ord.__lt = function(a, b) return number_of(a) < number_of(b) end
Ord.__le = function(a, b) return number_of(a) <= number_of(b) end
local one, two = setmetatable({n = 1}, Ord), setmetatable({n = 2}, Ord)
print(one < two, one > two, one <= two, two >= one, one < 2, 3 <= two, one > 0, two >= 3)

-- `__close`: variables close at the end of their block, the last first, and a return keeps its
-- values while they close.
local function closer(name)
  return setmetatable({}, {__close = function(v, e) print("close", name, e) end})
end
do
  local a <close> = closer("a")
  local b <close> = closer("b")
  local c <close> = nil
  print("in the block")
end
local function returns()
  local r <close> = closer("r")
  return "returned", 1, 2
end
print(returns())
for i = 0, 2 do
  local l <close> = closer("loop")
  if i == 1 then break end
end

-- `__gc`: a finalizer runs once its table is unreachable and `collectgarbage()` runs.
local function drop(name)
  setmetatable({name = name}, {__gc = function(o) print("finalize", o.name) end})
end
drop("first")
collectgarbage()
drop("second")
collectgarbage()
print("after the finalizers")

-- `__mode`: weak keys and weak values let go of tables that nothing else holds.
local function count(t)
  local n = 0
  local key = next(t)
  while key != nil do
    n = n + 1
    key = next(t, key)
  end
  return n
end
local keep = {}
local weak_keys = setmetatable({}, {__mode = "k"})
local weak_values = setmetatable({}, {__mode = "v"})
local function fill()
  weak_keys[keep] = "kept"
  weak_keys[{}] = "dropped"
  weak_keys["name"] = {}
  weak_values["kept"] = keep
  weak_values["dropped"] = {}
  weak_values["number"] = 1
end
fill()
collectgarbage()
print(count(weak_keys), weak_keys[keep], count(weak_values), weak_values.kept == keep)
print(weak_values.dropped, weak_values.number, weak_keys.name != nil)
