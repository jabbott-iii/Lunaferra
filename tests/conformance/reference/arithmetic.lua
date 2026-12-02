-- The Lua 5.5 twin of ../arithmetic.lua. It writes `^` for the script's `**`, `~` for its `^`,
-- `~=` for its `!=`, and `..` for its `+` on strings, and each loop runs over the same values
-- with Lua's bounds, which include the stop. Every result the script prints is the same in both
-- languages: the script leaves out integer powers, which give an integer in Lunaferra and a float
-- in Lua, `>>` of a negative number, and truth tests of zeros and empty strings, which differ.
-- `cargo xtask record` runs this script on PUC-Rio Lua 5.5.1 and saves what it prints to
-- arithmetic.out. Its header has as many lines as the script's, so each statement stays on the
-- same line in both.

-- Integers, which wrap around on overflow.
print(1 + 2, 7 - 10, 6 * 7, -(-5), 9223372036854775807 + 1, -9223372036854775807 - 2)
print(9223372036854775807 * 2, 0x7fffffffffffffff + 0x7fffffffffffffff, -(-9223372036854775807 - 1))

-- Division, which always gives a float.
print(7 / 2, 1 / 3, -1 / 4, 6 / 3, 2 / 3 * 3, 1 / 3 * 3)

-- Floor division and modulo, which round toward minus infinity.
print(7 // 2, -7 // 2, 7 // -2, -7 // -2, 6 // 3, -6 // 4)
print(7 % 3, -7 % 3, 7 % -3, -7 % -3, 6 % 3, -6 % 3)
print((-9223372036854775807 - 1) // -1, (-9223372036854775807 - 1) % -1, 5 // -1, 5 % -1)
print(7.5 // 2, -7.5 // 2, 7 // 2.0, 7.5 % 2, -7.5 % 2, 5.5 % -2, -6.0 % 3, 6.0 % -3)

-- An integer and a float give a float.
print(1 + 0.5, 3 - 0.0, 2 * 2.5, 9007199254740993 + 0.0, 1e308 * 10, -1e308 * 10)

-- Float powers whose results are exact, and those that overflow or divide by zero.
print(2.0 ^ 10, 0.5 ^ 3, 4.0 ^ 0.5, 2.0 ^ -2, 3.5 ^ 2, 1.5 ^ 1, 2 ^ 0.5 * 0)
print(10.0 ^ 400, 0.0 ^ -1, 0.0 ^ 3, -2.0 ^ 2, (-2.0) ^ 3, 1e309 ^ -1)

-- Unary minus, and a zero's sign.
print(-0.0, 0.0 * -1, -(2 - 2), -(2.0 - 2.0), 0.0 - 0.0, -0.0 + 0.0)

-- Bitwise operators on integers, and shifts of numbers that aren't negative.
print(12 & 10, 12 | 10, 12 ~ 10, ~5, ~0, 5 & -1, -1 ~ 5)
print(1 << 4, 1 << 62, 1 << 63, 1 << 64, 256 >> 4, 256 >> 64, 0x7fffffffffffffff >> 62)

-- Numbers compare exactly, across integers and floats.
print(1 == 1.0, 1 < 1.5, 2 <= 2.0, 3 > 2.5, -1 >= -1.0, 1 ~= 1.0, 2 > 2)
print(9007199254740993 == 9007199254740992.0, 9007199254740993 > 9007199254740992.0)
print(9223372036854775807 < 9223372036854775808.0, -9223372036854775807 - 1 == -9223372036854775808.0)
print(1e309 > 9223372036854775807, -1e309 < -9223372036854775807 - 1, 0.0 == -0.0)

-- Strings compare byte by byte.
print("a" < "b", "abc" < "abd", "" < "a", "Z" < "a", "abc" <= "abc", "b" > "abc", "10" < "9")
print("abc" == "abc", "abc" ~= "abd", "\0a" < "\0b", "a\0" > "a", "\255" > "a")

-- Other values are equal only to themselves, and nothing converts between strings and numbers.
local t = {}
print(t == t, t == {}, 1 == "1", "1" == 1, nil == false, true == true, print == print)

-- Lengths of strings, and joins.
print(#"", #"abc", #"\0\0", #("ab" .. "cd"), "ab" .. "cd" .. "ef", "" .. "", #t)

-- `and`, `or`, and `not`, on values that both languages agree are true or false.
print(nil or "x", false and 1, 1 and 2, nil and 1, false or nil, not nil, not 1, not "a")

-- Comparisons that choose a branch.
local function sign(n)
  if n < 0 then return -1 elseif n > 0 then return 1 else return 0 end
end
print(sign(-5), sign(0), sign(3.5), sign(-0.0), sign(-9223372036854775807 - 1))

-- Sums and products in loops: 25! wraps around.
local sum, product = 0, 1
for i = 1, 25 do
  sum = sum + i * i
  product = product * i
end
print(sum, product)
local x = 0.0
for i = 1, 10 do
  x = x + 0.1
end
print(x, x == 1.0, x < 1.0, x >= 0.99)
