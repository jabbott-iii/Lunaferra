-- The Lua 5.5 twin of ../tostring.lua. It writes `..` for the script's `+` on strings, and each
-- loop runs over the same values with Lua's bounds, which include the stop. Lua 5.5 writes a float
-- as Lunaferra must: with `%.15g`, or `%.17g` when 15 digits don't read back as the same float,
-- and with `.0` after one that looks like an integer, so each line it prints is the line the
-- script must print. It prints no NaN, whose sign PUC-Rio prints as the processor leaves it.
-- `cargo xtask record` runs this script on PUC-Rio Lua 5.5.1 and saves what it prints to
-- tostring.out. Its header has as many lines as the script's, so each statement stays on the same
-- line in both.

print(0, -1, 9223372036854775807, -9223372036854775807 - 1, 0x10, 0xff, 1e2 // 1)
print(0.0, -0.0, 1.0, -1.5, 100.0, 1e15, 1e16, 123456789012.0, 9007199254740992.0)
print(0.1, 0.2, 0.1 + 0.2, 1 / 3, 2 / 3, 1e100, -1e100, 1e-5, 0.0001, 0.000123456)
print(1.23e-308, 5e-324, 1.7976931348623157e308, 1e309, -1e309, 2.5e-7, 9223372036854775808.0)
print(1125899906842624.25, 1125899906842624.75, 123456789012345.6, 1e21, 1e21 + 1, 3.0e0)

-- `tostring` gives the same text, which joins with other strings.
print(tostring(1.0) .. "|" .. tostring(-0.0) .. "|" .. tostring(12) .. "|" .. tostring(1e300))
print(tostring(nil), tostring(true), tostring(false), tostring("text"), tostring(-7))

-- Floats spread over many exponents.
local x = 1.0
for i = 1, 120 do
  print(x, -x / 3)
  x = x * 37.5
end
x = 1.0
for i = 1, 120 do
  print(x, x * 7)
  x = x / 37.5
end
local y = 0.0
for i = 1, 30 do
  y = y + 0.1
  print(y, y * y)
end
