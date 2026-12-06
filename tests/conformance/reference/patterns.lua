-- The Lua 5.5 twin of ../patterns.lua. It writes `..` for the script's `+` on strings, 255 for
-- the end of its loop that stops before 256, and each position that counts from 0 in the script
-- as one that counts from 1: init + 1 for an init of 0 or more, and `places` and `found` take 1
-- from each position they print, where the script's print it as it is. So each line prints what
-- the script's prints, with the chunk name `patterns.lua` and the lines of this file, which keeps
-- the script's statements line for line. `cargo xtask record` runs this script on PUC-Rio Lua
-- 5.5.1 and saves what it prints to patterns.out.

local function show(...) print(select("#", ...), ...) end
local function places(...) local t = table.pack(...) for i = 1, t.n do if math.type(t[i]) == "integer" then t[i] = t[i] - 1 end end show(table.unpack(t, 1, t.n)) end
local function found(s, e, ...) if s then places(s, e + 1, ...) else show(s) end end

-- find returns where a match starts and ends, and its captures; a pattern without special
-- bytes, or a true plain flag, searches for plain text.
found(string.find("hello world", "o w"))
found(string.find("hello world", "o", 6))
found(string.find("hello world", "l", -3))
found(string.find("hello world", "xyz"))
found(string.find("hello", ""))
found(string.find("hello", "", 6))
show(string.find("hello", "", 7))
found(string.find("hello", "l", -100))
found(string.find("a.b+c", ".", 1, true))
found(string.find("a.b+c", ".+", 1, true))
found(string.find("a.b+c", ".+"))
found(string.find("a.b+c", "%.", 1, false))
found(string.find("a^b", "^b"))
found(string.find("a^b", "^b", 1, true))
found(string.find("a^b", "a^"))
found(string.find("a\0b", "\0"))
found(string.find("a\0b", "%z"))
found(string.find("a\0b", "[\0]"))
found(string.find("key = value", "(%w+)%s*=%s*(%w+)"))
found(string.find("hello", "()ll()"))
found(string.find("hello", "l+", 1, "yes"))
found(string.find("hello", "l+", 1, nil))

-- match returns the captures, or the whole match.
print(string.match("hello 123 world", "%d+"), string.match("key = value", "(%w+)%s*=%s*(%w+)"))
print(string.match("hello", "xyz"), string.match("hello", "^h"), string.match("hello", "^e"))
print(string.match("hello", "o$"), string.match("hello", "l$"), string.match("a$b", "$b"), string.match("a$b", "a$"))
places(string.match("hello", "()ll()"))
places(string.match("hello", "()"))
print(string.match("hello world", "%w+", 6), string.match("hello", ".", -1), string.match("hello", "h", 2))
print(string.match("  trim me  ", "^%s*(.-)%s*$"), string.match("[[nested]]", "%[(%b[])%]"))
print(string.match("f(a(b)c)d", "%b()"), string.match("f(a(b", "%b()"), string.match("'q'x", "%b''"))
print(string.match("THE (quick) fox", "%f[%a]%a+", 4), string.match("THE (quick) fox", "%f[%l]%a+"))
print(string.match("abc", "%f[%z]"), string.match("abc", "%f[^%z]"), string.match("ab", "%f[b]."))
print(string.match("abab", "(ab)%1"), string.match("abba", "(a)(b)%2%1"), string.match("abc", "(a)%1"))
print(string.match("aa", "()a%1"), string.match("abcabc", "((a)(b)c)%1"))
print(string.match("<<a>> <b>", "<(.-)>"), string.match("<<a>> <b>", "<(.*)>"), string.match("<<a>> <b>", "<(.+)>"))
print(string.match("aaa", "a-"), string.match("aaa", "a-$"), string.match("aaab", "a*b"), string.match("b", "a*b"))
print(string.match("color colour", "colou?r"), string.match("abc", "a?b?c?d?"), string.match("x", "x?x"))
print(string.match(string.rep("ab", 30), "(b+a)(.*)"))

-- Classes, their complements, and sets, over every byte.
local all = "" for c = 0, 255 do all = all .. string.char(c) end
for _, class in ipairs({"a", "c", "d", "g", "l", "p", "s", "u", "w", "x", "z"}) do
  local _, members = all:gsub("%" .. class, "")
  local _, others = all:gsub("%" .. class:upper(), "")
  print(class, members, others, #(all:match("%" .. class .. "+") or ""))
end
print(all:match("%d+"), all:match("%x+", 60), all:match("%u+"), all:match("%l+"), all:match("%w+", 60))
print(string.byte(all:match("%s+"), 0, 9), string.byte(all:match("[%s]+", 20), 0, 9))
print(("hello world"):gsub("[aeiou]", "*"), ("hello world"):gsub("[^aeiou ]", "*"))
print(("a-b]c^d%e"):gsub("[%]%-^%%]", "_"), ("a-b]c"):gsub("[]]", "_"), ("a-b]c"):gsub("[^]]", "_"))
print(("a-b"):gsub("[a-]", "_"), ("a-b"):gsub("[-b]", "_"), ("a-b"):gsub("[%a-]", "_"))
print(("abcxyz"):gsub("[b-dx-y]", "_"), ("ABC123"):gsub("[%l%d]", "_"), ("a.b"):gsub("[.]", "_"))

-- gsub replaces each match, or the first n, and returns the count.
print(string.gsub("aaa", "a-", "-"), string.gsub("aaa", "a*", "-"), string.gsub("aaa", "a?", "-"))
print(string.gsub("abc", "", "-"), string.gsub("", "", "x"), string.gsub("abc", ".-", "x"))
print(string.gsub("abc", "^", "-"), string.gsub("abc", "$", "-"), string.gsub("abc", "^.", ""))
print(string.gsub("hello world", "o", "0", 1), string.gsub("hello world", "o", "0", 9))
print(string.gsub("hello world", "^h", "H"), string.gsub("hello world", "^o", "O"))
print(string.gsub("abc", "%w", "%0%0"), string.gsub("abc", "%w", "%1."), string.gsub("abc", "%w", "%%"))
print(string.gsub("hello world", "(%w+)", "<%1>"), string.gsub("hello world", "(%w+) (%w+)", "%2 %1"))
print(string.gsub("50%", "%%", "%%%%"), string.gsub("a", "(a", "x"))
print(string.gsub("hello", "l", {l = "L"}), string.gsub("hello", ".", {h = "H", o = false}))
print(string.gsub("$name is $age", "%$(%w+)", {name = "Lua", age = "33"}))
print(string.gsub("abc", "%w", function(c) return c:upper() .. "." end))
print(string.gsub("abc", "%w", function(c) if c == "b" then return nil end return "[" .. c .. "]" end))
print(string.gsub("abc", "(%w)", function(c) return false end), string.gsub("abc", "", function() return "-" end))
print(string.gsub("ab", "(a)(b)", function(a, b, c) return tostring(c) end), string.gsub("ab", ".", function() end))
print(string.gsub("hello", "x", "y"), string.gsub("hello world", "%w+", "%0", 0), string.gsub("hello", "l", "L", -1))
print(string.gsub(string.rep("ab", 30), "b", "-"))

-- gmatch returns an iterator over the matches, from init on.
for word in string.gmatch("one two  three", "%a+") do print(word) end
for k, v in string.gmatch("a=1, b=2", "(%w+)=(%w+)") do print(k, v) end
for m in string.gmatch("baaac", "a*") do print("[" .. m .. "]") end
for m in string.gmatch("^a^a", "^a") do print(m) end
for m in string.gmatch("hello", "l", 4) do print(m) end
for m in string.gmatch("hello", "l", 11) do print(m) end
for m in string.gmatch("hello", "", 6) do print("[" .. m .. "]") end
for m in string.gmatch("hello", ".", -2) do print(m) end
for p, c in string.gmatch("abc", "()(.)") do places(p, c) end
local step = string.gmatch("ab", ".")
print(step(), step(), step(), step())

-- Malformed patterns and replacements, and bad arguments.
show(pcall(string.find, "a", "%"))
show(pcall(string.find, "a", "[a"))
show(pcall(string.find, "a", "[a%"))
show(pcall(string.find, "a", "[^"))
show(pcall(string.find, "a", "%b("))
show(pcall(string.find, "a", "%f"))
show(pcall(string.find, "a", "%fa"))
show(pcall(string.find, "a", "%1"))
show(pcall(string.find, "a", "%0"))
show(pcall(string.find, "a", "(a%1)"))
show(pcall(string.find, "a", "a)"))
show(pcall(string.match, "a", "a)"))
show(pcall(string.find, "a", "(a"))
show(pcall(string.match, "a", "(a"))
show(pcall(string.gsub, "a", "(a", "%1"))
show(pcall(string.gsub, "a", "(a", {}))
show(pcall(string.find, "", string.rep("()", 33)))
found(string.find("", string.rep("()", 32)))
show(pcall(string.find, string.rep("s", 200), string.rep("s?", 200)))
found(string.find(string.rep("s", 199), string.rep("s?", 199)))
show(pcall(string.gsub, "abc", "%w", "%2"))
show(pcall(string.gsub, "abc", "(%w)", "%2"))
show(pcall(string.gsub, "abc", "%w", "%x"))
show(pcall(string.gsub, "abc", "%w", "%"))
show(pcall(string.gsub, "abc", "%w", {a = true}))
show(pcall(string.gsub, "abc", "%w", function() return {} end))
show(pcall(string.gsub, "abc", "%w", function() error("inner") end))
show(pcall(string.gsub, "abc", "%w"))
show(pcall(string.gsub, "abc", "%w", true))
show(pcall(string.gsub, "abc", "%w", "x", 1.5))
show(pcall(string.gsub, "abc", "%w", nil, 1.5))
show(pcall(string.gsub, {}, "%w", "x"))
show(pcall(string.gmatch, "abc"))
show(pcall(string.match, "abc", "%"))
show(pcall(string.find, "abc", "b", 1.5))
show(pcall(string.find, {}, "b"))
show(pcall(string.find, "abc"))
show(pcall(function() return ("abc"):find("[") end))
show(pcall(function() for m in ("abc"):gmatch("%") do end end))
show(pcall(function() return ("abc"):gsub() end))
show(pcall(function() return ("abc"):gsub("b", "%9") end))
