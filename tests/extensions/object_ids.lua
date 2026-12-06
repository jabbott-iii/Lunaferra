-- Object IDs, which Lunaferra prints where PUC-Rio Lua prints an address (ADR-0019): `tostring`,
-- `print`, and f-strings write a table, a function, or a thread as its type, or its metatable's
-- `__name`, then `: #` and its ID, and `string.format`'s %p writes `#` and the ID of any object.
-- An object gets the state's next ID the first time its text or its %p is asked for, and keeps
-- it; IDs start at 1, and no ID is given twice, even after its object is freed. The expected
-- output, object_ids.out, is written from the standard library spec, and the conformance runner
-- compares it with what this script prints (ADR-0054).

local first = {}
print(first)
print(tostring(first), first)

-- Each object gets the next ID when it is first named, in the order they are asked for.
local a, b = {}, {}
print(b, a, b)

-- Lua and native functions alike are functions.
local function f() end
print(f, print)

-- A string `__name` names the type; any other value doesn't.
print(setmetatable({}, {__name = "Point"}))
print(setmetatable({}, {__name = 42}))

-- `__tostring` replaces the text, and asks for no ID.
print(setmetatable({}, {__tostring = function() return "custom" end}))

-- An f-string writes the same text as `tostring`.
print(f"{first} and {f}")

-- An ID is never given twice: the table freed here keeps its ID to itself.
print({})
collectgarbage()
print({})
print(first, b)

-- string.format's %p writes the same ID, and gives one to strings, lists, tuples, and sets too,
-- whose text shows no ID. Two short strings with the same bytes are one string, with one ID; a
-- long one is a string of its own. A value that isn't an object gives (null), as on PUC-Rio.
local long = string.rep("x", 41)
print(string.format("%p %p %p|%5p|%-5p|", first, f, b, a, a))
print(string.format("%p %p %p %p", "short", "sh" + "ort", long, string.rep("x", 41)))
print(string.format("%p %p %p %p", [1, 2], (1, 2), set([1]), print))
print(string.format("%p %p %p %p", nil, true, 1, 2.5))

-- An f-string writes each field when it is evaluated, so the objects in it take their IDs from
-- left to right, whatever their conversions.
local c, d = {}, {}
print(f"{c} {d!r}")
