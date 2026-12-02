-- Weak tables by reference counting (ADR-0018): a weak table holds no count on the tables and
-- functions of its weak keys or values, so an entry goes the moment nothing else holds its weak
-- part, with no `collectgarbage()`, where PUC-Rio Lua 5.5.1 waits for its collector. Strings and
-- numbers are never weak. A table's `__mode` takes effect when `setmetatable` gives it the
-- metatable, so a later change waits for the next `setmetatable` (ADR-0048). Lua 5.5 has no
-- counterpart to compare with, so weak.out holds the output written from the memory spec. Until
-- the conformance runner (M2.14) runs it, `crates/vm/tests/scripts.rs` runs it through the VM.

local function count(t)
  local n = 0
  local key = next(t)
  while key != nil do
    n = n + 1
    key = next(t, key)
  end
  return n
end

-- Weak keys: the entry goes with its key; a string key stays.
local weak_keys = setmetatable({}, {__mode = "k"})
local key = {}
weak_keys[key] = "value"
weak_keys["name"] = "kept"
print(count(weak_keys), weak_keys[key])
key = nil
print(count(weak_keys), weak_keys.name)

-- Weak values: the entry goes with its value, and `#` sees a value that went as `nil`.
local weak_values = setmetatable({}, {__mode = "v"})
local first, last = {}, {}
weak_values[0] = first
weak_values[1] = last
weak_values.number = 1
print(count(weak_values), #weak_values)
last = nil
print(count(weak_values), #weak_values, weak_values[1], weak_values.number)

-- Both: the entry goes with either part.
local both = setmetatable({}, {__mode = "kv"})
local k, v = {}, {}
both[k] = "by key"
both.by_value = v
print(count(both))
k, v = nil, nil
print(count(both))

-- A `__mode` set after `setmetatable` waits for the next one, which lets go of the keys that
-- only the table held.
local late = {}
local strong = setmetatable({}, late)
late.__mode = "k"
local only_here = {}
strong[only_here] = true
only_here = nil
print(count(strong))
setmetatable(strong, late)
print(count(strong))

-- Taking the mode away makes the table hold its entries again.
local held = {}
local weak = setmetatable({}, {__mode = "v"})
weak.x = held
setmetatable(weak, nil)
held = nil
print(count(weak), weak.x != nil)
