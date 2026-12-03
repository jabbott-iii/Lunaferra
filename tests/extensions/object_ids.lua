-- Object IDs, which Lunaferra prints where PUC-Rio Lua prints an address (ADR-0019): `tostring`,
-- `print`, and f-strings write a table, a function, or a thread as its type, or its metatable's
-- `__name`, then `: #` and its ID. An object gets the state's next ID the first time its text is
-- asked for, and keeps it; IDs start at 1, and no ID is given twice, even after its object is
-- freed. The expected output, object_ids.out, is written from the standard library spec. Until
-- the conformance runner of M2.14 runs it, `crates/stdlib/tests/scripts.rs` does (ADR-0054).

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
