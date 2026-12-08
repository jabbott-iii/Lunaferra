-- The io library with no file access and the time functions of os: reads of every format from the
-- end of the input, writes of strings and numbers to the standard files, their methods, buffering,
-- and seeks, the default files swapped and closed, lines, the errors of closed files, refused
-- paths, and dates written by each conversion, as tables, and from the far past and future.
print(io.read(), io.read("n", "l", "L", "a", 0, 5), io.type(io.stdin), io.type(io.stdout), io.type(42))
print(io.write("text ", 1, " ", 2.5, "\n") == io.stdout, io.stdout:write("x"):write("y\n"), io.stderr:write("e"))
print(io.stdout:setvbuf("line"), io.stdout:setvbuf("no", 10), io.stdout:seek(), io.stdin:seek("end", 3), io.stdout:flush(), io.flush())
print(pcall(io.read, "x"), pcall(io.read, 1.5), pcall(io.write, {}), pcall(io.stdin.close, io.stdin), io.stdin:read(-1))
for line in io.lines() do print(line) end
for a, b in io.stdin:lines("n", 3) do print(a, b) end
local out = io.output()
print(io.output(io.stderr) == io.stderr, io.write("to stderr"), io.output(out) == out, io.input() == io.stdin)
print(pcall(io.open, "x"), pcall(io.lines, "x"), pcall(io.input, "x"), pcall(io.popen, "ls"), pcall(io.tmpfile), pcall(dofile, "x"), loadfile("x"))
print(pcall(io.open, "x", "rw"), pcall(io.lines, nil, table.unpack({}, 0, 300)), tostring(io.stdout):sub(0, 5), io.close(io.stdout))
print(loadfile(), dofile(), loadfile(nil, "t"), pcall(loadfile, nil, "B"))
print(os.date("!%a %A %b %B %c %C %d %D %e %F %g %G %h %H %I %j %m %M %n %p %r %R %S %t %T %u %U %V %w %W %x %X %y %Y %z %Z %%", 1000000000))
local t = os.date("!*t", -62135596800)
print(t.year, t.month, t.day, t.yday, t.wday, t.isdst, os.date("*t", 0).hour, os.difftime(1 << 62, -(1 << 62)), pcall(os.date, "%Q", 0))
print(pcall(os.date, "!%c", 1 << 62), pcall(os.date, "%c"), os.date(string.rep("%Y", 100), 0):len(), os.time, os.clock, os.exit, os.getenv)
