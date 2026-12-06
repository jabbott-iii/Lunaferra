-- string.format as Lua 5.5 has it: each conversion with its flags, width, and precision, the
-- rounding of decimal and hexadecimal floats, the infinities, subnormal numbers, the largest and
-- smallest floats, %q's literals, %p's text for a value that isn't an object, and each error the
-- arguments and the format can raise, caught by `pcall` and printed. The conformance runner
-- compares what this script prints with reference/string_format.out, which PUC-Rio Lua 5.5.1
-- printed for its twin, reference/string_format.lua. It formats no NaN, which PUC-Rio prints as
-- `nan` or `-nan` by its sign where Lunaferra prints every NaN as `nan` (ADR-0028), and no object
-- with %p, which PUC-Rio prints as an address and Lunaferra as an ID (ADR-0019). It passes no
-- numeric string where a number goes and no number as the format, which PUC-Rio would convert
-- (ADR-0023), and no float with an integer value where an integer goes, which PUC-Rio would take
-- (ADR-0024).

-- show prints what pcall returned, with each control byte and each byte past 126 written as a
-- backslash and its decimal code, so the recorded output stays printable text.
local function escape(value)
  if type(value) == "string" then return (string.gsub(value, "[\0-\31\127-\255]", function(c) return string.format("\\%d", string.byte(c)) end)) end
  return value
end
local function show(ok, result) print(ok, escape(result)) end

-- d and i write an integer in decimal, u its 64 bits as an unsigned number, o in octal, and x and
-- X in hexadecimal, each with the flags, width, and precision of C's printf.
print(string.format("%d %i %d %d", 42, -7, 0, 9223372036854775807))
print(string.format("%5d|%-5d|%05d|%+d|% d|%+ d|", 42, 42, 42, 5, 5, 5))
print(string.format("%.3d|%.0d|%5.0d|%5.3d|%-5.3d|%05.3d|", 7, 0, 0, -7, 7, 7))
print(string.format("%+.0d|% .0d|%-08u|%u|%u", 0, 0, 9, -1, 123))
print(string.format("%o %#o %#.0o %#5o %#.3o", 8, 8, 0, 8, 8))
print(string.format("%x %X %#x %#X %#x %x", 255, 255, 255, 255, 0, -1))
print(string.format("%08x|%-#8x|%#08x|%#x|", 255, 255, 255, 1))
print(string.format("%d %x %o", -9223372036854775807 - 1, -9223372036854775807 - 1, -9223372036854775807 - 1))
print(string.format("%-+ 0d|%--5d|%00d|%0-5d|", 1, 1, 1, 1))

-- c writes the byte whose code is the integer's low eight bits.
print(escape(string.format("%c%c%c|%5c|%-5c|[%c]|%c", 76, 117, 97, 65, 66, 0, 321)))

-- e, E, f, g, and G write a float in decimal, rounded to the nearest of the exact binary value,
-- with ties to even; an integer is converted to a float first.
print(string.format("%e|%e|%.0e|%#.0e|%E|%.0e", 0, 1.5, 1.5, 2.5, 12345.6789, 0))
print(string.format("%12.3e|%-12.3e|%012.3e|%+.3e|%e", -1.5, 1.5, -1.5, 0.0, -0.0))
print(string.format("%f|%.0f %.0f %.0f|%#.0f|%.20f", 1/3, 0.5, 1.5, 2.5, 3, 0.1))
print(string.format("%5.1f|%-8.2f|%08.2f|%+f|% f|", 3.14159, 3.14159, -3.14159, 1, 1))
print(string.format("%.2f %.1f %.1f %.3f %f", 2.675, 0.25, 0.35, -0.0005, -0.0))
print(string.format("%.99f", 1/3))
print(string.format("%f", 1e300))
print(string.format("%g %g %g %g %g %g", 100000, 1e6, 1e-4, 1e-5, 0.0001234, 123456789))
print(string.format("%#g %#.3g %.0g %G %.1g %.3g %g", 1, 1, 0.5, 1e-10, 0.05, 99.95, -0.0))
print(string.format("%#.0f|%#.0e|%#g|%#.0g|%-+ #0f|", 1, 1, 1, 1, 1))
print(string.format("%g|%.15g|%.16g|%.17g", 9.2233720368547758e18, 0.1, 0.1, 0.1))
print(string.format("%.99g", 0.1))

-- The smallest subnormal float, the largest subnormal float, the smallest normal float, and the
-- largest float, whose 17 significant digits read back as each float.
print(string.format("%.17g %.17g", 4.9406564584124654e-324, 2.2250738585072009e-308))
print(string.format("%.17g %.17g", 2.2250738585072014e-308, 1.7976931348623157e308))
print(string.format("%g|%e|%.3e|%G", 4.9406564584124654e-324, 2.2250738585072009e-308, 1.7976931348623157e308, -1.7976931348623157e308))
print(tonumber(string.format("%.17g", 4.9406564584124654e-324)) == 4.9406564584124654e-324)
print(tonumber(string.format("%.17g", 2.2250738585072009e-308)) == 2.2250738585072009e-308)
print(tonumber(string.format("%.17g", 1.7976931348623157e308)) == 1.7976931348623157e308)
print(tonumber(string.format("%.17g", 0.1)) == 0.1, tonumber(string.format("%.17g", 1/3)) == 1/3)
print(string.format("%.99e", 4.9406564584124654e-324))
print(string.format("%.99g", 4.9406564584124654e-324))
print(string.format("%f", 1.7976931348623157e308))
print(string.format("%.99f", -1.7976931348623157e308))

-- a and A write a float in hexadecimal, with as many digits as it needs, or rounded to the
-- precision with ties to even.
print(string.format("%a %A %a %a %a %a", 1, 1, 0.1, -0.0, 3, 0))
print(string.format("%.3a|%10.1a|%-12a|%#a|%+a|", 1/3, 1.5, 2, 0.5, 3))
print(string.format("%.0a %.0a %.0a %.1a %.1a", 1.5, 2.5, 0.5, 1.96875, 1.03125))
print(string.format("%a %a", 4.9406564584124654e-324, 2.2250738585072009e-308))
print(string.format("%A %a %.2a", 1.7976931348623157e308, 2.2250738585072014e-308, 4.9406564584124654e-324))

-- The infinities print as inf and -inf in every float conversion, and the 0 flag pads them with
-- spaces.
print(string.format("%f %e %g %a %E %G %A", 1e400, 1e400, -1e400, -1e400, 1e400, -1e400, 1e400))
print(string.format("%5f|%-6e|%010g|%+f|%010a|%-+8.3A|% e|", 1e400, -1e400, 1e400, 1e400, 1e400, 1e400, 1e400))

-- s writes what tostring would, cut to the precision and padded to the width; a string of 100
-- bytes or more, with no precision, goes to the output whole.
print(string.format("%s|%5s|%-5s|%.2s|%5.1s|%.0s|%.s|", "abc", "abc", "abc", "abc", "abc", "abc", "abc"))
print(string.format("%s %s %s %s %s %s", nil, true, 12, 1.5, -0.0, 1e400))
print(string.format("%10s|%10.4s|%-10.4s|", 9.2233720368547758e18, "abcdefg", "abcdefg"))
print(string.format("%s|%5s|", setmetatable({}, {__tostring = function() return "T" end}), setmetatable({}, {__tostring = function() return 42 end})))
print(string.format("%-99s|%5s|", string.rep("x", 110), string.rep("w", 100)))
print(string.format("%.3s|%5s|", string.rep("y", 150), string.rep("z", 99)))
print(escape(string.format("%s", "a\0b")), string.format("%s", "%d"))
show(pcall(string.format, "%5s", "a\0b"))
show(pcall(string.format, "%s", setmetatable({}, {__tostring = function() return {} end})))

-- q writes a literal that reads back as the value: a quoted string, an integer, a float in
-- hexadecimal, 1e9999 or -1e9999 for the infinities, nil, or a boolean.
print(escape(string.format("%q", "a\"b\\c\nd\re\0f\0001\127")))
print(escape(string.format("%q", "\200\255\t")))
-- The smallest integer's literal is compared rather than printed, since the runner takes 0x and 12
-- or more hexadecimal digits in the output for a memory address.
print(string.format("%q %q %q %q", 1, 1.5, 0.1, -0.0), string.format("%q", -9223372036854775807 - 1) == "0x8000000000000000")
print(string.format("%q %q %q %q %q", 1e400, -1e400, nil, false, 9.2233720368547758e18))

-- p writes (null) for a value that isn't an object, with the width and the - flag of s.
print(string.format("%p|%10p|%-10p|%p|%p|", nil, true, 1, 2.5, false))

-- %% writes one %, other bytes go to the output as they are, and extra arguments are ignored.
print(string.format("100%% sure|%%%d%%|", 5), string.format(""), string.format("plain"), string.format("%d", 1, 2))

-- Each error the arguments raise: a missing value, and a value of the wrong type.
show(pcall(string.format))
show(pcall(string.format, "%d"))
show(pcall(string.format, "%d %d", 1))
show(pcall(string.format, "%y"))
show(pcall(string.format, "%"))
show(pcall(string.format, "a%"))
show(pcall(string.format, "%d", 1.5))
show(pcall(string.format, "%x", 1e100))
show(pcall(string.format, "%c", 1.5))
show(pcall(string.format, "%d", "x"))
show(pcall(string.format, "%c", "A"))
show(pcall(string.format, "%a", {}))
show(pcall(string.format, "%e", nil))
show(pcall(string.format, "%f", true))
show(pcall(string.format, "%q", {}))
show(pcall(string.format, "%q", print))
show(pcall(string.format, {}))

-- Each error the format raises: an unknown conversion, a flag the conversion doesn't take, a width
-- or a precision of more than two digits, and a format item too long to read.
show(pcall(string.format, "%y", 1))
show(pcall(string.format, "%5", 1))
show(pcall(string.format, "%", 1))
show(pcall(string.format, "a%", 1))
show(pcall(string.format, "%5%"))
show(pcall(string.format, "%5%", 1))
show(pcall(string.format, "%\0d", 1))
show(pcall(string.format, "%5\0", 1))
show(pcall(string.format, "%100d", 1))
show(pcall(string.format, "%1.100f", 1))
show(pcall(string.format, "%.100a", 1.5))
show(pcall(string.format, "%1.2.3d", 1))
show(pcall(string.format, "%05.3.d", 1))
show(pcall(string.format, "%00000000000000000000d", 1))
show(pcall(string.format, "%0000000000000000000000d", 1))
show(pcall(string.format, "%.5c", 65))
show(pcall(string.format, "%05c", 65))
show(pcall(string.format, "%#d", 1))
show(pcall(string.format, "%+u", 1))
show(pcall(string.format, "%+x", 1))
show(pcall(string.format, "% o", 1))
show(pcall(string.format, "%#c", 1))
show(pcall(string.format, "%5q", "x"))
show(pcall(string.format, "%-q", "x"))
show(pcall(string.format, "%.3p", nil))
show(pcall(string.format, "%05p", nil))
show(pcall(string.format, "%#s", "a"))
show(pcall(string.format, "%ld", 1))
show(pcall(string.format, "%hd", 1))
show(pcall(string.format, "%n", 1))
show(pcall(string.format, "%F", 1))
show(pcall(string.format, "%b", 1))
show(pcall(string.format, "%i%", 1))
