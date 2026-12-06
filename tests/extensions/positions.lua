-- Positions that count from 0 in the base and string libraries (ADR-0023): `select(i, ...)` gives
-- the arguments from position i on, and from the end for a negative i; `ipairs` visits t[0], t[1],
-- and so on, to the first nil; and the string functions take bytes i to j - 1, as Python's slices
-- do, and give 0-based positions. A position is an integer: a numeric string, which PUC-Rio Lua
-- would convert, raises the wrong-type error, and so does a float, even one with an integer value
-- (ADR-0024). The expected output, positions.out, is written from the standard library spec, and
-- the conformance runner compares it with what this script prints (ADR-0054).

-- select from the start, and past the end.
print(select(0, "a", "b", "c"))
print(select(1, "a", "b", "c"))
print(select(2, "a", "b", "c"))
print(select(3, "a", "b", "c"))
print(select(9, "a", "b", "c"))
print(select(0))

-- select from the end.
print(select(-1, "a", "b", "c"))
print(select(-3, "a", "b", "c"))
print(pcall(select, -4, "a", "b", "c"))
print(select("#", "a", "b"), select("#"))

-- ipairs from 0.
for i, v in ipairs({"a", "b", "c"}) do print(i, v) end
for i, v in ipairs({}) do print(i, v) end
for i, v in ipairs({[0] = "zero", [1] = "one", [3] = "three"}) do print(i, v) end
print(select(2, ipairs({})))

-- A position must be an integer.
print(pcall(select, "1", "a"))
print(pcall(select, 1.0, "a"))
print(pcall(select, 1.5, "a"))
local step = ipairs({})
print(pcall(step, {}, "0"))
print(pcall(step, {}, 0.0))
print(step({"a", "b"}, 0))

-- string.sub takes bytes i to j - 1, and j is #s by default.
local name = "Lunaferra"
print(name:sub(0, 5), name:sub(-3), name:sub(4), name:sub(2, -2), name:sub(-9, 1))
print(name:sub(5, 2) == "", name:sub(9) == "", name:sub(-100, 100))

-- string.byte takes byte i by default, and byte 0 without i; for i = -1, the last byte.
print(name:byte(), name:byte(1), name:byte(-1), name:byte(-2))
print(name:byte(0, 3))
print(name:byte(9))

-- string.find returns the match's start and its end, so s:sub(start, stop) is the match, and
-- searches from init; init #s finds only an empty match, and an init past the end finds nothing.
local start, stop = name:find("aferr")
print(start, stop, name:sub(start, stop))
print(name:find("r", 7))
print(name:find("r", -3))
print(name:find("a", -1))
print(name:find(""))
print(name:find("", 9))
print(name:find("", 10))
print(name:find("f.r"))
print(name:find("fer", 0, true))

-- A position capture gives a 0-based position, in match, gmatch, and gsub's replacements.
print(name:match("()fer()"))
print(name:match("()", 3))
for i, j in name:gmatch("()r()") do print(i, j) end
for i in ("ab"):gmatch("()") do print(i) end
for w in ("one two"):gmatch("%a+", 4) do print(w) end
for i in ("ab"):gmatch("()", 3) do print(i) end
print(("abc"):gsub("()", "%1 "))
print(("abc"):gsub("()b", function(i) return "[" + tostring(i) + "]" end))
print(("abc"):gsub("()", {[0] = "<", [3] = ">"}))

-- A string position must be an integer too.
print(pcall(string.sub, "abc", "1"))
print(pcall(string.sub, "abc", 1.0))
print(pcall(string.byte, "abc", 0, 1.5))
print(pcall(string.find, "abc", "b", 1.0))
