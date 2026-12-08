-- The io library as Lua 5.5 has it, with the base functions loadfile and dofile: the standard
-- files and their methods; files opened in each mode, written, read by every format, moved in
-- with seek, and closed, by close or as a <close> variable; numerals read by the rules of
-- read("n"); lines over a file or the default input, with formats, which closes a file that
-- io.lines opened at its end; the default files that input and output set; the system's errors as
-- nil, a message, and a number; chunks read from files, past a byte order mark and a first line
-- that starts with #; and each error the arguments or a closed file can raise, caught by `pcall`
-- and printed. The conformance runner compares what this script prints with reference/io.out,
-- which PUC-Rio Lua 5.5.1 printed for its twin, reference/io.lua. The script names its files by
-- names alone, which reach a folder of the run's own here and the twin's folder under `lua`, and
-- removes them at its end. It prints a file's type, never its text, which holds an object ID here
-- and an address in PUC-Rio (ADR-0019), passes no float where an integer goes and no number where
-- a name goes, which PUC-Rio would convert (ADR-0023, ADR-0024), and seeks between a read and a
-- write, which C requires.

-- show prints how many values it gets and what they are, and fails calls f in a function of its
-- own, so that an error names the function as a method and the line of the call.
local function show(...) print(select("#", ...), ...) end
local function fails(f) show(pcall(f)) end
local A, B, C, MISSING = "io_a.txt", "io_b.txt", "io_chunk.lua", "io_missing.txt"

-- io.write writes strings as they are and numbers as tostring writes them, and returns the
-- default output; the standard files' methods return the file; io.type tells an open file, a
-- closed one, and any other value; standard files never close, and stdout can't seek.
show(io.write("one ", 2, " ", 3.5, " ", -0.0, " ", 1e100, " ", 1 << 62, " ", math.huge, "\n") == io.stdout)
show(io.stdout:write("a", "b"):write("c\n") == io.stdout, io.stderr:write() == io.stderr)
show(io.type(io.stdout), io.type(io.stdin), io.type(io.stderr), io.type(42), io.type(nil), io.type({}))
show(io.stdin:close())
show(io.stdout:close())
show(io.stdout:setvbuf("full"), io.stdout:setvbuf("line", 100), io.stdout:setvbuf("no"))
show(io.stdout:flush(), io.flush())
show(io.stdout:seek())
show(pcall(io.type))
show(pcall(io.write, {}))
show(pcall(io.write, "partial ", true))
fails(function() return io.stdout:seek("bad") end)
fails(function() return io.stdout:seek("set", 1.5) end)
fails(function() return io.stdout:setvbuf("bad") end)
fails(function() return io.stdout:setvbuf() end)
fails(function() return io.stdout.write({}) end)

-- A file opened with "w" is made empty and written; close gives true once, and every method of a
-- closed file raises an error after it.
local f = io.open(A, "w")
show(io.type(f), f:write("first line\n", 42, " 0x1F -3.5e2 .5\n", "\n", "last") == f, f:close(), io.type(f), tostring(f))
show(pcall(f.close, f))
show(pcall(f.write, f, "x"))
show(pcall(f.read, f))
show(pcall(f.lines, f))
show(pcall(f.seek, f))
show(pcall(f.flush, f))
show(pcall(f.setvbuf, f, "no"))
show(pcall(io.close, f))

-- read gives a line without its newline by default or with "l", with it for "L", numerals for
-- "n", the rest of the file for "a", which is "" at the end, and up to n bytes for n, where 0
-- tests for the end, and a negative n raises an error; each read after the end gives nil, and a
-- read stops at the first format that fails. seek moves from the start, the current position, or
-- the end, and gives the position.
f = io.open(A)
show(f:read())
show(f:read("n", "n", "n", "n"))
show(f:read("l"), f:read("L"))
show(f:read("a"))
show(f:read("a"), f:read(), f:read(0), f:read("n"), f:read(5), f:read("L"))
show(f:read("*a"), f:read("*l"))
show(f:seek("set"), f:read(5), f:read(0), f:seek(), f:seek("cur", -2), f:read(3), f:seek("end"), f:seek("end", -4), f:read("a"))
show(f:seek("set", 11), f:read(2, "n", "l", 1))
show(f:seek("set", 30), f:read(2, "l", "n", "l"))
show(f:seek("set", -1))
fails(function() return f:read(-1) end)
fails(function() return f:read("x") end)
fails(function() return f:read({}) end)
fails(function() return f:read(1.5) end)
fails(function() return f:read(nil) end)
show(f:close())

-- A numeral is read as Lua's lexer reads one, after spaces: hexadecimal with an exponent, a
-- decimal point, and a sign; a numeral that doesn't end well is nil and loses what was read, and
-- one past 200 bytes is nil and leaves the rest.
f = io.open(B, "w")
show(f:write("  0x10p2 1e+2 -.5 +7 0xA.8 1e 0x 9.5.3 --1 0XaP-1 ", string.rep("1", 250), " 3") == f, f:close())
f = io.open(B)
show(f:read("n"), f:read("n"), f:read("n"), f:read("n"), f:read("n"))
show(f:read("n"))
show(f:read("n"))
show(f:read("n"), f:read("n"))
show(f:read("n"))
show(f:read("n"), f:read("n"))
show(f:read("n"))
show(f:read("n"), f:read("n"), f:read("n"))
show(f:close())

-- lines reads a line at each call, or the formats it gets; io.lines gives the function, two nils,
-- and the file, which it closes at the end; a file's lines leaves it open.
for line in io.lines(A) do io.write("[", line, "]") end
print()
for a, b in io.lines(A, 1, "l") do show(a, b) end
local it, n1, n2, file = io.lines(A, "L")
show(type(it), n1, n2, io.type(file))
show(it(), it(), it(), it())
show(it())
show(io.type(file), pcall(it))
f = io.open(A)
for line in f:lines() do end
show(io.type(f), f:read("a"), f:seek("set", 6), f:lines("n")(), f:lines(4, 1)())
show(f:close())
show(pcall(io.lines, MISSING))
fails(function() for line in io.lines(A, "x") do end end)
fails(function() for line in io.lines(".") do end end)
local many = {}
for i = 0, 251 do many[i] = "l" end
show(pcall(io.lines, A, table.unpack(many)))

-- io.output and io.input take a name or a file and give the default file, which io.write,
-- io.read, io.lines, and io.close without a file use; a closed default file raises an error.
show(io.output(B) == io.output(), io.write("default\n", 1, "\n") == io.output(), io.close(), io.type(io.output()))
show(pcall(io.write, "x"))
show(pcall(io.close))
show(io.output(io.stdout) == io.stdout, io.output() == io.stdout)
show(io.input(B) == io.input(), io.read(), io.read("n"))
for line in io.lines(nil, "L") do show(line) end
show(io.read(), io.close(io.input()))
show(pcall(io.read))
show(pcall(io.lines))
show(io.input(io.stdin) == io.stdin, io.read(), io.read("a"), io.read(0), io.read("n"))
for line in io.lines() do show(line) end
show(pcall(io.input, MISSING))
show(pcall(io.output, f))
show(pcall(io.input, {}))

-- open takes the modes [rwa]%+?b*, and gives nil, the name and the system's message, and its
-- number for a file it can't open. "w+" reads what it wrote, "a" can't read, "a+" reads from the
-- start and writes at the end, "r+" writes in place, and "r" can't write.
show(pcall(io.open, A, "rw"))
show(pcall(io.open, A, "r+bx"))
show(pcall(io.open, A, ""))
show(pcall(io.open))
show(io.open(MISSING))
show(io.open(MISSING, "r+"))
show(io.open(MISSING, "rb"))
f = io.open(B, "w+")
show(f:write("abc") == f, f:seek("set"), f:read("a"), f:close())
f = io.open(B, "ab")
show(f:write("def") == f, f:read())
show(f:close())
f = io.open(B, "a+")
show(f:read("a"), f:write("ghi") == f, f:seek("set"), f:read("a"), f:close())
f = io.open(B, "r+b")
show(f:read(2), f:seek("cur"), f:write("X") == f, f:seek("cur"), f:read("a"), f:seek("set"), f:read("a"), f:close())
f = io.open(B, "r")
show(f:write("x"))
show(f:write() == f)
show(f:close())
f = io.open(B, "wb")
show(f:setvbuf("no"), f:write("12", 3.0) == f, f:setvbuf("line"), f:write("\n4") == f, f:flush(), f:close())
show(io.open(B):read("a"))

-- A folder opens but can't be read, and gives the system's error for every format; lines raises
-- it.
f = io.open(".")
show(io.type(f))
show(f:read())
show(f:read("a"))
show(f:read("n"))
show(f:read(0))
show(f:read(3))
show(f:close())

-- A <close> variable closes its file when its block ends.
do local g <close> = io.open(A); f = g; show(g:read(5)) end
show(io.type(f))

-- loadfile and dofile read a chunk from a file, skipping a byte order mark and a first line that
-- starts with #, which keeps the lines' numbers, and name it after the file; loadfile returns nil
-- and the message for a file that can't be opened or read or a chunk that doesn't compile, which
-- dofile raises, and dofile returns what the chunk returns. Without a name, both read the
-- standard input, here empty.
f = io.open(C, "w")
show(f:write("#!/usr/bin/env lua\nlocal a, b = ...\nreturn a, b, x\n") == f, f:close())
show(loadfile(C)(1, 2))
show(loadfile(C, "t", {x = "env"})(3))
show(pcall(loadfile(C, "bt", nil)))
show(loadfile(C, "b"))
show(dofile(C))
show(pcall(loadfile, C, "B"))
show(pcall(loadfile, {}))
f = io.open(C, "w")
show(f:write("\xEF\xBB\xBF# a comment\nreturn 7, ...\n") == f, f:close())
show(dofile(C), loadfile(C)(8))
f = io.open(C, "w")
show(f:write("\xEF\xBB\xBFreturn 9") == f, f:close(), dofile(C))
f = io.open(C, "w")
show(f:write("\xEFXreturn 10") == f, f:close())
show(loadfile(C))
f = io.open(C, "w")
show(f:write("x = = 1") == f, f:close())
show(loadfile(C))
show(pcall(dofile, C))
f = io.open(C, "w")
show(f:write("\n\nerror('boom')") == f, f:close())
show(pcall(dofile, C))
show(loadfile(MISSING))
show(pcall(dofile, MISSING))
show(loadfile("."))
show(loadfile()())
show(dofile())

-- read("n") reads a numeral that starts with 0 as C's strtod does; a read that fails after it has
-- read values raises only its error; io.close, __gc, and __tostring check their file, and popen its
-- mode, before it runs anything; the default output, once closed, raises an error; and a path
-- through a folder that doesn't exist can't be opened.
f = io.open(A, "w")
show(f:write("012 0 0x1F 00 7 rest\nline\n") == f, f:close())
f = io.open(A)
show(f:read("n", "n", "n", "n", "n"))
fails(function() return f:read("l", "z") end)
show(f:read("a"), f:close())
fails(function() return io.close(5) end)
fails(function() return getmetatable(io.stdout).__gc(5) end)
fails(function() return getmetatable(io.stdout).__tostring(5) end)
fails(function() return io.popen("echo", "rw") end)
io.output(B)
show(io.close())
fails(function() return io.flush() end)
show(io.output(io.stdout) == io.stdout)
show(loadfile("io_missing.txt/x"))
fails(function() return io.lines("io_missing.txt/x") end)

-- os.remove and os.rename give true, or nil, the system's message, and its number; remove names
-- the file in its message, rename doesn't.
show(os.rename(A, MISSING), os.rename(MISSING, A))
show(os.rename(MISSING, B))
show(os.remove(A), os.remove(B), os.remove(C))
show(os.remove(A))
show(io.open(A))
