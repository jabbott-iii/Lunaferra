-- The text of numbers: integers in decimal, and floats with 15 significant digits, or 17 when 15
-- don't read back as the same float, with `.0` after a float whose text looks like an integer.
-- The loops print floats over many exponents, made by multiplying and dividing, which give the
-- same bits in both languages. No NaN is printed: PUC-Rio prints its sign, which depends on the
-- processor, while Lunaferra writes every NaN as `nan` (ADR-0028), which
-- ../extensions/operators.lua checks. The conformance runner (M2.14) will compare what this script
-- prints with reference/tostring.out, which PUC-Rio Lua 5.5.1 printed for its twin,
-- reference/tostring.lua. Until then, `crates/vm/tests/scripts.rs` runs it through the VM.

print(0, -1, 9223372036854775807, -9223372036854775807 - 1, 0x10, 0xff, 1e2 // 1)
print(0.0, -0.0, 1.0, -1.5, 100.0, 1e15, 1e16, 123456789012.0, 9007199254740992.0)
print(0.1, 0.2, 0.1 + 0.2, 1 / 3, 2 / 3, 1e100, -1e100, 1e-5, 0.0001, 0.000123456)
print(1.23e-308, 5e-324, 1.7976931348623157e308, 1e309, -1e309, 2.5e-7, 9223372036854775808.0)
print(1125899906842624.25, 1125899906842624.75, 123456789012345.6, 1e21, 1e21 + 1, 3.0e0)

-- `tostring` gives the same text, which joins with other strings.
print(tostring(1.0) + "|" + tostring(-0.0) + "|" + tostring(12) + "|" + tostring(1e300))
print(tostring(nil), tostring(true), tostring(false), tostring("text"), tostring(-7))

-- Floats spread over many exponents.
local x = 1.0
for i = 0, 120 do
  print(x, -x / 3)
  x = x * 37.5
end
x = 1.0
for i = 0, 120 do
  print(x, x * 7)
  x = x / 37.5
end
local y = 0.0
for i = 0, 30 do
  y = y + 0.1
  print(y, y * y)
end
