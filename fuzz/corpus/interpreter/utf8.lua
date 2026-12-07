-- The utf8 library: char up to 2^31 - 1, len, codepoint, offset, and codes over characters of one
-- to four bytes, positions from 0, characters counted from 0, `lax` by Python's truth, and the
-- errors of bad arguments, positions, and bytes that start no character, caught by `pcall`.
local s = "a\u{F1}\u{20AC}\u{1F600}b"
print(#s, utf8.char(72, 105, 0x10FFFF, 0x7FFFFFFF) == "Hi\u{10FFFF}\u{7FFFFFFF}", utf8.char())
for c in s:gmatch(utf8.charpattern) do print(#c, utf8.codepoint(c)) end
print(utf8.len(s), utf8.len(s, 1), utf8.len(s, 2), utf8.len(s, 0, -1), utf8.len("\xED\xA0\x80"))
print(utf8.len("\xED\xA0\x80", 0, 3, true), utf8.len("\xED\xA0\x80", 0, 3, 0), utf8.len("\xFE"))
print(utf8.codepoint(s, 0, #s), utf8.codepoint(s, -1), utf8.codepoint("\u{7FFFFFFF}", 0, 1, "lax"))
print(utf8.offset(s, 0), utf8.offset(s, 3), utf8.offset(s, -1), utf8.offset(s, 0, 9), utf8.offset(s, 9))
print(utf8.offset(s, -2, 6), utf8.offset("", 0), utf8.offset("", -1), utf8.offset(s, 5))
for p, c in utf8.codes(s) do print(p, c) end
for p, c in utf8.codes("\xED\xA0\x80a", true) do print(p, c) end
local step = utf8.codes(s)
print(step(s, -1), step(s, 0), step(s, 0.5), step(s, #s), step(s, math.maxinteger))
print(pcall(utf8.char, -1), pcall(utf8.char, 0x80000000), pcall(utf8.char, 1.5), pcall(utf8.char, "1"))
print(pcall(utf8.len, s, 12), pcall(utf8.len, s, 0, 12), pcall(utf8.len, 1), pcall(utf8.len, s, 0.0))
print(pcall(utf8.codepoint, s, 2), pcall(utf8.codepoint, s, 11), pcall(utf8.codepoint, s, -12))
print(pcall(utf8.offset, s, 1, 2), pcall(utf8.offset, s, 0, 12), pcall(utf8.offset, "\x80", 0))
print(pcall(utf8.codes, "\x80"), pcall(function() for _ in utf8.codes("a\xFF") do end end))
print(pcall(function() for _ in utf8.codes("ab\x80") do end end), pcall(utf8.codes))
local long = string.rep("\u{20AC}", 300)
print(utf8.len(long), utf8.offset(long, 299), select("#", utf8.codepoint(long, 0, #long)))
print(utf8.offset(long, 0, -1), utf8.offset(long, -300), #utf8.char(table.unpack({utf8.codepoint(long, 0, 30)})))
