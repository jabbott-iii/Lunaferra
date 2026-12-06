-- Packing: each option of string.pack, string.packsize, and string.unpack, the byte orders, the
-- alignments that ! and X set, strings of fixed size, with their length, and ended by a zero byte,
-- unpack's positions from 0 and from the end, and the errors of bad formats and arguments, caught
-- by `pcall`.
local f = "<i3 >I5 =j !8 h Xi8 d f n c4 s2 z x b B l L J T i16"
local s = string.pack(f, -5, 1 << 39, -1, 7, 2.5, 0.1, -0.0, "ab", "len", "zero", 1, 2, 3, 4, 5, 6, -7)
print(#s, string.unpack(f, s))
print(string.packsize("!4 b Xi4 i2 c3"), string.packsize("i\0i"), ("<i2"):pack(258), ("b"):unpack("\200"))
print(string.unpack("b", "abc", -1), string.unpack("s1 z", "\3abcde\0", 0), string.unpack("", "abc", 3))
for form in ["i0", "i17", "!3 i4", "X", "Xc1", "c", "y", "c9223372036854775807", "s", "z", "i4294967297"] do
  print(pcall(string.packsize, form), pcall(string.pack, form, 1))
end
print(pcall(string.pack, "i1", 128), pcall(string.pack, "I1", -1), pcall(string.pack, "c2", "abc"))
print(pcall(string.pack, "s1", ("x"):rep(256)), pcall(string.pack, "z", "a\0b"), pcall(string.pack, "i4"))
print(pcall(string.unpack, "i9", ("\255"):rep(8) + "\0"), pcall(string.unpack, "z", "abc"), pcall(string.unpack, "b", "abc", 4))
