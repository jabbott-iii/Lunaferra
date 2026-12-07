-- The Lua 5.5 twin of ../utf8.lua. It passes each byte position that counts from 0 in the script
-- as one that counts from 1, i + 1, and each end of a range, which the script's ranges stop
-- before, as the last position the range covers, which keeps its number, or for a negative end,
-- j - 1. It passes each of offset's n that counts from 1 in the script, n + 1, since PUC-Rio's
-- offset counts the character at byte i as 1, and keeps an n of 0 or less. Its len, offset, and
-- each print each position they get 1 less, so each line prints what the script's prints, with
-- the chunk name `utf8.lua` and the lines of this file, which keeps the script's statements line
-- for line. `cargo xtask record` runs this script on PUC-Rio Lua 5.5.1 and saves what it prints
-- to utf8.out. The comments above each group of calls are the script's, word for word, and say
-- what the group checks. Like the script, it passes `lax` only as `true`, and converts nothing
-- that Lunaferra wouldn't (ADR-0023, ADR-0024).

-- show prints how many values pcall returned and what they were. len prints what utf8.len
-- returns, offset what utf8.offset returns, and each the position and the code point of each
-- character that utf8.codes visits.
local function show(...) print(select("#", ...), ...) end
local function len(...) local n, p = utf8.len(...) if p then print(n, p - 1) else print(n) end end
local function offset(...) local i, j = utf8.offset(...) if i then print(i - 1, j) else print(i) end end
local function each(s, lax) for p, c in utf8.codes(s, lax) do print(p - 1, c) end end

-- s holds characters of one, two, three, four, and one byte, at bytes 0, 1, 3, 6, and 10.
local s = "a\u{F1}\u{20AC}\u{1F600}b"
print(#s)

-- charpattern matches the bytes of one character.
print(utf8.charpattern == "[\0-\x7F\xC2-\xFD][\x80-\xBF]*", #utf8.charpattern)
for c in s:gmatch(utf8.charpattern) do print(#c, c) end
print(("\xFF\x80a"):match(utf8.charpattern), #("\xC2"):match(utf8.charpattern))

-- char encodes each code point in one to six bytes, up to 2^31 - 1, surrogates included.
print(utf8.char(72, 105), utf8.char(), utf8.char(0x7F) == "\x7F", utf8.char(0) == "\0")
print(utf8.char(0x80) == "\xC2\x80", utf8.char(0x7FF) == "\xDF\xBF", utf8.char(0x800) == "\xE0\xA0\x80")
print(utf8.char(0xFFFF) == "\xEF\xBF\xBF", utf8.char(0x10000) == "\xF0\x90\x80\x80", utf8.char(0x10FFFF) == "\u{10FFFF}")
print(utf8.char(0xD800) == "\xED\xA0\x80", utf8.char(0x7FFFFFFF) == "\u{7FFFFFFF}", #utf8.char(0x1FFFFF), #utf8.char(0x200000))
print(#utf8.char(0x3FFFFFF), #utf8.char(0x4000000), utf8.char(0xF1, 0x20AC, 0x1F600, 98) == s:sub(2))
show(pcall(utf8.char, -1))
show(pcall(utf8.char, 0x80000000))
show(pcall(utf8.char, math.mininteger))
show(pcall(utf8.char, 65, nil))
show(pcall(utf8.char, 1.5))
show(pcall(utf8.char, {}))

-- len counts the characters that start from byte i up to j, by default all of them, or returns
-- fail and the position of the first byte in the range that starts no character.
len(s)
len(s, 2)
len(s, 4)
len(s, 1, 6)
len(s, 1, 7)
len(s, -1)
len(s, -5)
len(s, 1, -2)
len(s, 12)
len(s, 1, -13)
len(s, 3)
len(s, 6, 6)
len("")
len("\xFF")
len("a\xC2")
len("\xC0\x80")
len("\xE0\x9F\xBF")
len("\xED\xA0\x80")
len("\xED\xA0\x80", 1, 3, true)
len("\xF4\x90\x80\x80")
len("\xF4\x90\x80\x80", 1, 4, true)
len("\u{7FFFFFFF}", 1, 6, true)
len("\xFE", 1, 1, true)
len("abc", 1, 2)
show(pcall(utf8.len, s, 13))
show(pcall(utf8.len, s, -12))
show(pcall(utf8.len, s, 1, 12))
show(pcall(utf8.len))
show(pcall(utf8.len, s, nil, {}))

-- codepoint returns the code points of the characters that start from byte i up to j, by default
-- the one at i.
show(utf8.codepoint(s))
show(utf8.codepoint(s, 2))
show(utf8.codepoint(s, 1, 11))
show(utf8.codepoint(s, 1, -2))
show(utf8.codepoint(s, -1))
show(utf8.codepoint(s, 7, 7))
show(utf8.codepoint(s, 4, 3))
show(utf8.codepoint(s, 6, 2))
show(utf8.codepoint(s, 12, 11))
show(utf8.codepoint("\xED\xA0\x80", 1, 1, true))
show(utf8.codepoint("\u{7FFFFFFF}", 1, 1, true))
show(pcall(utf8.codepoint, s, 3))
show(pcall(utf8.codepoint, "\xED\xA0\x80"))
show(pcall(utf8.codepoint, "\xFF"))
show(pcall(utf8.codepoint, s, 12))
show(pcall(utf8.codepoint, s, -12))
show(pcall(utf8.codepoint, s, 1, 12))
show(pcall(utf8.codepoint))

-- offset finds character n counted from the one that holds byte i: 0 is that character, 1 the
-- next, and -1 the one before. It returns the position of the character's first byte and the
-- position after its last, or fail when the string ends first.
offset(s, 0)
offset(s, 2)
offset(s, 4)
offset(s, 5)
offset(s, 6)
offset(s, 7)
offset(s, -1)
offset(s, -5)
offset(s, -6)
offset(s, 0, 5)
offset(s, 0, 10)
offset(s, 2, 4)
offset(s, -1, 4)
offset(s, 0, 12)
offset(s, 3, -1)
offset("", 0)
offset("", -1)
show(pcall(utf8.offset, "\x80\x80a", 0, 2))
show(pcall(utf8.offset, "\x80", 0))
show(pcall(utf8.offset, s, 2, 3))
show(pcall(utf8.offset, s, 0, 13))
show(pcall(utf8.offset, s, 0, -12))
show(pcall(utf8.offset, s))

-- codes visits the first byte and the code point of each character, and raises an error at a byte
-- that starts no character, or one followed by a byte that continues none.
each(s)
each("")
each("\xED\xA0\x80", true)
each("a\u{7FFFFFFF}", true)
show(pcall(each, "\xED\xA0\x80"))
show(pcall(each, "a\xFFb"))
show(pcall(each, "ab\x80"))
show(pcall(each, "\xC2"))
show(pcall(each, "\xF4\x90\x80\x80"))
show(pcall(utf8.codes, "\x80"))
show(pcall(utf8.codes))
print(utf8.codes(s) == utf8.codes("x"), utf8.codes(s, true) == utf8.codes("x", true), utf8.codes(s) == utf8.codes(s, true))
local step, text, control = utf8.codes(s)
print(text == s, control - 1)
-- The function that codes returns takes only a string, called directly or by a `for`.
local next = utf8.codes("ab")
show(pcall(next, {}, 0))
show(pcall(function() for _ in (utf8.codes("a")), {}, 0 do end end))
