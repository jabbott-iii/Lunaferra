#!/usr/bin/env lunaferra
-- Each kind of token and trivia, for the lexer target to mutate.
--[==[ a long
comment ]==]
local a <const>, b = 0x7fffffffffffffff, 0xA.8p-2 + 3e+2 - .5 * 5. // 1E-3 % 007
local s = "\a\b\f\n\r\t\v\\\"\'\65\x41\u{7FFFFFFF}\z
   end" .. 'q' .. [[
long]] .. [=[x]]=]
print(f"{a!r:>{b}.2} {{b}} {s=}", a ~= b, a != b, a == b, a <= b, a >= b)
a = a << 1 >> 2 & 3 | 4 ^ ~5 ** 6 / 8 + #t - -a
if a < b and not (b > a) or x in t and y not in t and z is nil and w is not nil then goto done end
::done:: x = [1, 2, ...]; t[1].k:m "arg" {}; y = 1 if x else 2
