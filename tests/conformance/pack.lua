-- string.pack, string.packsize, and string.unpack as Lua 5.5 has them: each format option, the
-- byte orders, the alignments that ! and X set, the strings of fixed size, with their length, and
-- ended by a zero byte, unpack's positions, which count from 0, and each error the arguments and
-- the format can raise, caught by `pcall` and printed. The conformance runner compares what this
-- script prints with reference/pack.out, which PUC-Rio Lua 5.5.1 printed for its twin,
-- reference/pack.lua. The native sizes are those of x86-64 Linux, where the output is recorded and
-- which Lunaferra keeps on every target (ADR-0028). It packs no NaN, whose bits can differ between
-- processors (ADR-0028), passes no numeric string where a number goes and no number where a string
-- goes, which PUC-Rio would convert (ADR-0023), and no float with an integer value where an
-- integer goes, which PUC-Rio would take (ADR-0024).

-- show prints what pcall returned, with each control byte and each byte past 126 written as a
-- backslash and its decimal code, so the recorded output stays printable text; hex writes a packed
-- string's bytes in hexadecimal; and unpacked prints how many values unpack returned, then the
-- values, the last of which is the position after the bytes it read.
local function escape(value)
  if type(value) == "string" then return (string.gsub(value, "[\0-\31\127-\255]", function(c) return string.format("\\%d", string.byte(c)) end)) end
  return value
end
local function show(ok, result) print(ok, escape(result)) end
local function hex(s) return (string.gsub(s, ".", function(c) return string.format("%02x", string.byte(c)) end)) end
local function unpacked(...) print(select("#", ...), ...) end

-- packsize gives the bytes a format packs: l, L, j, J, T, n, and d take 8, i and I 4 without a
-- size, and ! without a size aligns to 16, as on x86-64 Linux. Nothing is aligned before a !.
print(string.packsize("b"), string.packsize("B"), string.packsize("h"), string.packsize("H"), string.packsize("i"), string.packsize("I"))
print(string.packsize("l"), string.packsize("L"), string.packsize("j"), string.packsize("J"), string.packsize("T"))
print(string.packsize("f"), string.packsize("d"), string.packsize("n"), string.packsize("x"), string.packsize("c10"), string.packsize("c0"))
print(string.packsize("i1"), string.packsize("i7"), string.packsize("I16"), string.packsize(""), string.packsize(" < > = "))
print(string.packsize("!bi16"), string.packsize("!bj"), string.packsize("!4bj"), string.packsize("!bh"), string.packsize("bj"))
print(string.packsize("!8 b Xi8"), string.packsize("!8 b Xh"), string.packsize("b Xi8"), string.packsize("!2 b i3 b"), string.packsize("!8 c3 d"))
print(string.packsize("i\0i"), string.packsize("c9223372036854775799"))
show(pcall(string.packsize, "s"))
show(pcall(string.packsize, "z"))
show(pcall(string.packsize, "i4s1"))
show(pcall(string.packsize, "c9000000000000000000c9000000000000000000"))
show(pcall(string.packsize))
show(pcall(string.packsize, nil))

-- pack writes integers in the byte order that <, >, and = set, = and the default being
-- little-endian, and extends the sign of a negative integer past its eighth byte.
print(hex(string.pack("<i4", 1)), hex(string.pack(">i4", 1)), hex(string.pack("=i4", 1)), hex(string.pack("i4", -2)))
print(hex(string.pack("b", -1)), hex(string.pack("B", 255)), hex(string.pack("<h", -2)), hex(string.pack(">H", 65535)))
print(hex(string.pack("<i3", -8388608)), hex(string.pack(">I3", 16777215)), hex(string.pack("<j", 1)), hex(string.pack(">J", -1)))
print(hex(string.pack("<i9", -1)), hex(string.pack(">i9", -2)), hex(string.pack("<I9", -1)), hex(string.pack(">i16", 1)))
print(hex(string.pack("<j", -9223372036854775807 - 1)), hex(string.pack(">j", 9223372036854775807)), hex(string.pack("<l", 2)), hex(string.pack("<T", 3)))
print(hex(string.pack("<i2 >i2 =i2", 1, 2, 3)), hex(string.pack("b B", 127, 128)), #string.pack("i\0i", 1, 2))

-- An integer that doesn't fit in its bytes raises an error, and so does a missing one: pack marks
-- the end of its arguments with a nil, which the error names.
show(pcall(string.pack, "i1", 128))
show(pcall(string.pack, "i1", -129))
show(pcall(string.pack, "I1", 256))
show(pcall(string.pack, "I1", -1))
show(pcall(string.pack, "i2", 32768))
show(pcall(string.pack, "I7", 1 << 56))
show(pcall(string.pack, "i4"))
show(pcall(string.pack, "i4i4", 1))
show(pcall(string.pack, "i4", 1.5))
show(pcall(string.pack, "i4", {}))
show(pcall(string.pack, "i4", nil))

-- f writes the float of 4 bytes nearest the number, and d and n the float of 8 bytes, with the
-- infinities, negative zero, and subnormal floats as they are.
print(hex(string.pack("<f", 1.5)), hex(string.pack(">f", -2)), hex(string.pack("<d", 1.5)), hex(string.pack(">n", 0.1)))
print(hex(string.pack(">d", 1e400)), hex(string.pack(">d", -1e400)), hex(string.pack(">d", -0.0)), hex(string.pack(">d", 4.9406564584124654e-324)))
print(hex(string.pack(">f", 0.1)), hex(string.pack(">f", 1e40)), hex(string.pack(">f", 16777217)), hex(string.pack(">f", 1e-46)))
show(pcall(string.pack, "d"))
show(pcall(string.pack, "f", true))

-- c writes a string padded with zeros to its size, s its length and then the string, and z the
-- string and a zero byte.
print(hex(string.pack("c5", "abc")), hex(string.pack("c3", "abc")), hex(string.pack("c0", "")), hex(string.pack("<s1", "hi")), hex(string.pack(">s2", "hi")))
print(hex(string.pack("<s", "")), hex(string.pack("z", "hi")), hex(string.pack("z", "")), hex(string.pack("<s9", "a")), hex(string.pack("c2", "a\0")))
show(pcall(string.pack, "c2", "abc"))
show(pcall(string.pack, "s1", string.rep("x", 256)))
show(pcall(string.pack, "z", "a\0b"))
show(pcall(string.pack, "c1"))
show(pcall(string.pack, string.format("c%d", 1 << 62), ""))

-- ! sets the most an item is aligned to, and each item is aligned to its size or to that, the
-- smaller; X aligns to the option after it, which it otherwise ignores. c and z are never aligned.
print(hex(string.pack("!4 b i4", 1, 2)), hex(string.pack("!4 b Xi4 b", 1, 2)), hex(string.pack("! b h", 1, 2)), hex(string.pack("!2 b j", 1, 2)))
print(hex(string.pack("<!8 b x d", 1, 0.5)), hex(string.pack("!8 b c3 j", 1, "abc", 2)), hex(string.pack("!4 b s2", 1, "z")), hex(string.pack("b Xi4 b", 1, 2)))
show(pcall(string.pack, "!3 i4", 1))
show(pcall(string.pack, "X"))
show(pcall(string.pack, "Xc2"))
show(pcall(string.pack, "Xz"))
show(pcall(string.pack, "X<"))
show(pcall(string.pack, "X\0i4"))

-- A size outside its limits, an unknown option, and a result too long raise errors. A number stops
-- before a digit that could take it past the largest integer, and the next option starts there.
show(pcall(string.pack, "i0"))
show(pcall(string.pack, "i17"))
show(pcall(string.pack, "s0"))
show(pcall(string.pack, "!17"))
show(pcall(string.pack, "i4294967297"))
show(pcall(string.pack, "c"))
show(pcall(string.pack, "y"))
show(pcall(string.pack, "c9223372036854775807"))
show(pcall(function() return string.pack("i4 \200", 1) end))
show(pcall(string.pack, "jjc9223372036854775799", 1, 2))
show(pcall(string.pack))

-- unpack reads the values back, and returns the position after the last byte it read.
unpacked(string.unpack("<i4", "\1\0\0\0"))
unpacked(string.unpack(">i2 <i2 b B", "\1\2\1\2\255\255"))
unpacked(string.unpack("<i3 <I3", "\255\255\255\255\255\255"))
unpacked(string.unpack("<i9 <I9", string.rep("\255", 9) + "\1" + string.rep("\0", 8)))
unpacked(string.unpack("<j >J", string.pack("<j >J", -9223372036854775807 - 1, -1)))
unpacked(string.unpack("<f >d n", string.pack("<f >d n", 0.1, 1e400, -0.0)))
unpacked(string.unpack("c3 c0 z s1 x", "abcdef\0\2gh\0"))
unpacked(string.unpack("<s2 z", "\0\0\0"))

-- unpack starts at the position its third argument gives, from 0 on, or counting back from the
-- end when it is negative; alignment counts from the start of the string, not from there.
unpacked(string.unpack("b", "abc", 1))
unpacked(string.unpack("b", "abc", -1))
unpacked(string.unpack("b", "abc", -10))
unpacked(string.unpack("", "abc", 3))
unpacked(string.unpack("!4 b Xi4 i4", "\1\0\0\0\2\0\0\0", 1))
show(pcall(string.unpack, "b", "abc", 4))
show(pcall(string.unpack, "b", "abc", 3))
show(pcall(string.unpack, "i4", "abc"))
show(pcall(string.unpack, "z", "abc"))
show(pcall(string.unpack, "s1", "\5abc"))
show(pcall(string.unpack, "i9", string.rep("\255", 8) + "\0"))
show(pcall(string.unpack, "I9", string.rep("\255", 8) + "\1"))
show(pcall(string.unpack, "<s9", "\1\0\0\0\0\0\0\0\1x"))
show(pcall(string.unpack, "!4 Xi4", "ab", 1))
show(pcall(string.unpack, "i4"))
show(pcall(string.unpack, "i4", "abcd", 1.5))
show(pcall(string.unpack, "y", "abc"))

-- A packed string reads back as the values it was packed from, and each function is a method of
-- the format, which counts as the function's first argument in an error.
local s = string.pack("<i4 z s1 d", 7, "abc", "de", 2.5)
print(#s, hex(s))
unpacked(string.unpack("<i4 z s1 d", s))
print(("<i2"):pack(258) == "\2\1", ("i4"):packsize(), (("b"):unpack("\200")))
show(pcall(function() return ("z"):packsize() end))
show(pcall(function() return ("i1"):pack(200) end))
show(pcall(function() return string.pack("i1", 200) end))
show(pcall(function() return string.unpack("i4", "abc") end))
