-- The Lua 5.5 twin of ../string.lua. It writes each position that counts from 0 in the script as
-- one that counts from 1: i + 1 for a start i of 0 or more, and j - 1 for a negative end j, since
-- the script's ranges stop before their end and Lua's include it. So each line prints what the
-- script's prints: every value is the same in both languages, with the chunk name `string.lua`
-- and the lines of this file, which keeps the script's statements line for line.
-- `cargo xtask record` runs this script on PUC-Rio Lua 5.5.1 and saves what it prints to
-- string.out.

local function show(...) print(select("#", ...), ...) end

-- len counts bytes, and the strings' metatable makes each function a method of every string.
print(string.len(""), string.len("abc"), ("a\0b"):len(), #"a\0b", ("abc"):len())
print(getmetatable("").__index == string, getmetatable("abc") == getmetatable(""))
print(type(string.byte), ("").upper == string.upper, rawget(getmetatable(""), "__index") == string)
show(pcall(string.len))
show(pcall(string.len, {}))
show(pcall(function() return ("abc").len() end))
show(pcall(function() local t = {len = string.len} return t:len() end))
show(pcall(function() local len = string.len return len(true) end))

-- lower and upper change ASCII letters only, and reverse reverses the bytes.
print(string.lower("MiXeD 123 _Z@["), string.upper("MiXeD 123 _z`{"))
print(string.byte(string.lower("\xC0\xDE"), 1, 2))
print(string.byte(string.upper("\xE0\xFE"), 1, 2))
print(string.reverse(""), string.reverse("abc"), string.reverse("a\0b") == "b\0a")
print(("Lunaferra"):upper(), ("Lunaferra"):upper():lower():reverse(), string.rep("ab", 30):upper())
show(pcall(string.lower, nil))
show(pcall(string.upper, true))
show(pcall(string.reverse))
show(pcall(function() return string.upper({}) end))

-- rep repeats a string, with a separator between the copies.
print(string.rep("ab", 3), string.rep("ab", 3, ", "), string.rep("ab", 1, ", "))
print(string.rep("x", 0) == "", string.rep("x", -1) == "", string.rep("", 5) == "", string.rep("", 3, "-"))
print(#string.rep("abc", 1000), #string.rep("abc", 1000, "--"), string.rep("ab", 2, "\0") == "ab\0ab")
show(pcall(string.rep, "xx", 9223372036854775807))
show(pcall(string.rep, "x", 9223372036854775807, ","))
show(pcall(string.rep, "x", 4611686018427387904, "x"))
show(pcall(string.rep))
show(pcall(string.rep, "x"))
show(pcall(string.rep, "x", 1.5))
show(pcall(string.rep, "x", 2, {}))
show(pcall(function() return ("x"):rep() end))

-- sub returns a range of bytes, from a start to an end it includes.
local s = "Lunaferra"
print(s:sub(1), s:sub(5), s:sub(10) == "", s:sub(11) == "")
print(s:sub(1, 4), s:sub(5, 9), s:sub(3, 2) == "", s:sub(6, 3) == "", s:sub(1, 100))
print(s:sub(-5), s:sub(-5, -2), s:sub(-100, 2), s:sub(1, -101) == "", s:sub(-1, -2) == "")
print(s:sub(-9223372036854775807 - 1, 9223372036854775807), s:sub(9223372036854775807) == "")
print(string.sub("a\0b", 2, 2) == "\0", string.sub("", 1) == "", string.sub("", -1, 5) == "")
show(pcall(string.sub, s))
show(pcall(string.sub, s, 1.5))
show(pcall(string.sub, s, 1, {}))
show(pcall(string.sub, nil, 1))
show(pcall(function() return s:sub() end))

-- byte returns bytes as integers, and char makes a string of them.
print(string.byte("A"), string.byte("ABC", 2), string.byte("ABC", -1), string.byte("ABC", -3))
show(string.byte("ABC", 1, 3))
show(string.byte("ABC", 4))
show(string.byte("ABC", 2, 1))
show(string.byte(""))
show(string.byte("ABC", -10))
show(string.byte("ABC", -2, -2))
show(string.byte("ABC", 1, -2))
show(string.byte("ABC", -9223372036854775807 - 1, 9223372036854775807))
show(string.byte("\0\255", 1, 2))
show(pcall(string.byte, "ABC", 1.5))
show(pcall(string.byte, "ABC", 1, 1.5))
show(pcall(string.byte))
show(pcall(function() return ("ABC"):byte({}) end))
print(string.char(), string.char(76, 117, 97), string.char(0, 255) == "\0\255")
print(string.char(string.byte("Lunaferra", 1, 9)))
show(pcall(string.char, 256))
show(pcall(string.char, -1))
show(pcall(string.char, 65, 66, 1.5))
show(pcall(string.char, 65, nil))
show(pcall(function() return string.char(0, 0, {}) end))
