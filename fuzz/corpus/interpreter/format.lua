-- Formatting: each conversion of string.format with its flags, width, and precision, %q and %p,
-- f-string fields with conversions, `=`, and specs of the format mini-language that hold fields of
-- their own, the base function format, a `__format` metamethod, and the errors of bad formats and
-- specs, caught by `pcall`.
local x, w, p, t = 3.14159, 9, 2, setmetatable({}, {__format = function(v, s) return "<" + s + ">" end})
print(string.format("%5d|%-5i|%05u|%#o|%#x|%X|%c|%-3c|", 42, -7, 9, 8, 255, 3054, 65, 66))
print(string.format("%e|%.3E|%10.2f|%-8g|%#G|%a|%.1A|", 1/3, 12345.678, -2.5, 1e-5, 2.0, 0.1, 1.96875))
print(string.format("%s|%5.2s|%q|%q|%q|%p|%p|%%", "abc", "xyz", "a\n\0\"", 1e400, -9223372036854775807 - 1, t, nil))
print(f"{x:>{w}.{p}f}|{x!r:<10}|{x=}|{'é':★^5}|{1234567:,}|{255:#_b}|{0.25:.1%}|{-0.0:z}|{t:spec}|{t}")
print(format(x, ".3e"), format("ab", "^6"), format(42), format(t), format(t, ""), format(-1e400, "+"))
for spec in ["d", ",s", ".", "=5", "+c", "99999999999999999999", "abc", "z"] do
  print(pcall(format, 1.5, spec), pcall(format, "s", spec), pcall(format, 65, spec))
end
for form in ["%y", "%100d", "%1.2.3f", "%5q", "%.3p", "%#s", "%000000000000000000000d", "a%"] do
  print(pcall(string.format, form, 1))
end
print(pcall(string.format, "%d", 1.5), pcall(string.format, "%d", "1"), pcall(function() return f"{ {}:>5}" end))
