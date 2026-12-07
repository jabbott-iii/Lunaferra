-- Positions that count from 0 in the base, string, table, utf8, and math libraries (ADR-0023):
-- `select(i, ...)` gives the arguments from position i on, and from the end for a negative i;
-- `ipairs` visits t[0], t[1], and so on, to the first nil; the string functions take bytes i to
-- j - 1, as Python's slices do, and give 0-based positions; the table functions take elements i
-- to j - 1, where a negative position names a negative key (ADR-0062); the utf8 functions take
-- bytes i to j - 1 and give 0-based positions, and `utf8.offset` counts characters from 0
-- (ADR-0064); and `math.random(m, n)` draws from m to n - 1. A position is an integer: a numeric
-- string, which PUC-Rio Lua would convert, raises the wrong-type error, and so does a float, even
-- one with an integer value (ADR-0024). The expected output, positions.out, is written from the
-- standard library spec, and the conformance runner compares it with what this script prints
-- (ADR-0054).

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

-- The table functions take positions from 0, and ranges that stop before their end: insert from 0
-- to #t, remove from 0 to #t with #t - 1 by default, concat and unpack from i to j - 1, move from
-- a1[f] to a1[e - 1], and pack from 0, with the count in n. A negative position names a negative
-- key, not one counted back from the end, and remove doesn't check a position of #t - 1.
local letters = {"a", "b", "c"}
table.insert(letters, 0, "z")
print(table.concat(letters, " "), table.remove(letters), table.remove(letters, 0), table.concat(letters, " "))
print(table.concat({"a", "b", "c", "d"}, "", 1, 3), table.unpack({"a", "b", "c"}, 1, 2))
print(table.unpack(table.move({"a", "b", "c"}, 0, 2, 1)))
local packed = table.pack("a", "b")
print(packed.n, packed[0], packed[1], packed[2])
local negatives = {[-1] = "minus one", "zero"}
print(table.unpack(negatives, -1, 1))
print(pcall(table.insert, negatives, -1, "x"))
print(table.remove(negatives, 0), table.remove(negatives, -1), negatives[-1])

-- A table function's position is an integer too, and so is the length that __len gives it: a
-- numeric string, a float with an integer value, and a __len of 2.0 each raise an error, and
-- concat joins strings only (ADR-0062).
print(pcall(table.insert, {}, "0", "x"))
print(pcall(table.insert, {}, 0.0, "x"))
print(pcall(table.remove, {"a"}, 0.0))
print(pcall(table.concat, {"a"}, "", "0"))
print(pcall(table.unpack, {"a"}, 0, 1.0))
print(pcall(table.move, {"a"}, 0, 1, "0"))
print(pcall(table.create, "2"))
print(pcall(table.create, 2.0))
print(pcall(table.insert, setmetatable({}, {__len = function() return 2.0 end}), "x"))
print(pcall(table.concat, {1, 2}))
print(pcall(table.concat, {"a", "b"}, 0))

-- utf8.len and utf8.codepoint take bytes i to j - 1, and j is #s by default for len and i + 1
-- for codepoint; len's fail gives the 0-based position of the byte that starts no character.
local word = "a\u{F1}b"
print(#word, utf8.len(word), utf8.len(word, 1), utf8.len(word, 0, 1), utf8.len(word, 3))
print(utf8.len(word, 2))
print(utf8.codepoint(word), utf8.codepoint(word, 1), utf8.codepoint(word, -1))
print(utf8.codepoint(word, 0, -1))
print(select("#", utf8.codepoint(word, 1, 1)))

-- utf8.offset counts characters from 0: 0 is the one that holds byte i, 1 the next, and -1 the
-- one before. It returns the character's start and the position after its last byte, so
-- s:sub(utf8.offset(s, n)) is the character, and i is 0 by default, or #s for a negative n.
print(utf8.offset(word, 0), utf8.offset(word, 1))
print(utf8.offset(word, 2), utf8.offset(word, 3), utf8.offset(word, 4))
print(utf8.offset(word, 0, 2), utf8.offset(word, -1), utf8.offset(word, -2, 3))
print(word:sub(utf8.offset(word, 1)), word:sub(utf8.offset(word, -1)))
print(pcall(utf8.offset, word, 1, 2))

-- utf8.codes visits the 0-based position of each character's first byte, from a control of -1.
for p, c in utf8.codes(word) do print(p, c) end
print(select(1, utf8.codes(word)) == word, select(2, utf8.codes(word)))

-- math.random(n) draws from 0 to n - 1, and math.random(m, n) from m to n - 1, so a range of one
-- integer gives it each time, and one of none is empty.
local seen = {}
for _ = 0, 1000 do seen[math.random(4)] = true end
print(seen[-1], seen[0], seen[1], seen[2], seen[3], seen[4])
print(math.random(1), math.random(7, 8), math.random(-2, -1))
print(pcall(math.random, 3, 3))
print(pcall(math.random, 0, -1))

-- A utf8 position and a math.random bound are integers too.
print(pcall(utf8.len, word, "1"))
print(pcall(utf8.codepoint, word, 1.0))
print(pcall(utf8.offset, word, 1, 0.0))
print(pcall(math.random, "3"))
print(pcall(math.random, 1, 3.0))
