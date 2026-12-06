-- The string library: each function, the methods strings take from it, positions from 0, each
-- kind of pattern item, captures, `%b`, `%f`, back references, replacements by a string, a
-- function, and a table, and the errors of bad patterns and arguments, caught by `pcall`.
local s = "Lunaferra 5.5, (nested (parens)) and words"
print(#s, s:len(), s:upper(), s:lower(), s:reverse(), s:sub(0, 9), s:sub(-5))
print(s:byte(0, 3), string.char(76, 117, 110, 97), ("ab"):rep(3, "-"))
print(s:find("5.5", 0, true), s:find("%d+"), s:find("(%a+)", 10))
print(s:match("%b()"), s:match("^(%a+)%s*()"), s:match("%f[%w]%w+$"))
print(("hello hello"):match("(h%a+) %1"), ("  trim  "):match("^%s*(.-)%s*$"))
for word, at in s:gmatch("(%a+)()") do print(word, at) end
print(s:gsub("%w+", "<%0>"))
print(s:gsub("(%w+) (%w+)", "%2 %1", 1))
print(s:gsub("%a", {L = "l", a = false}))
print(s:gsub("%d", function(d) return "[" + d + "]" end))
print(("x = 1, y = 2"):gsub("(%w+) = (%w+)", "%2 = %1"), ("a,b,,c"):gsub(",", ";"))
print(("[%a-z]"):find("[%[%]]"), ("abc"):find("[^a]"), ("a.b"):find("%."), ("a+b"):find("+", 0, 1))
print(("key=val"):match("(%w+)=(%w*)"), ("f(a(b)c)"):gsub("%b()", ""), ("THE (quick) fox"):find("%f[%a]%a+"))
for p in ["(", "%", "[a", "%b", "%f", "(()", "%1", "a)", "%g+", "[]", "[^]", ".-$"] do
  print(pcall(string.find, s, p))
end
print(pcall(string.rep, "xy", 1 << 62), pcall(string.char, 256), pcall(string.gsub, s, "a", 1))
print(pcall(string.gsub, s, "a", "%9"), pcall(string.byte, s, 0.5), pcall(string.sub))
print(("ab"):rep(0), ("x"):rep(-1), (""):rep(1000), s:sub(100), s:byte(100))
print(getmetatable("").__index == string, pcall(string.gsub, s, "(a", print))
