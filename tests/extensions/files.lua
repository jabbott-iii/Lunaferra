-- Where the io and os libraries differ from PUC-Rio's on purpose (ADR-0068): a file's text holds
-- its object ID, never an address (ADR-0019); no float stands in for an integer, nor a number for
-- a string, even where PUC-Rio would convert it (ADR-0023, ADR-0024); a date table's fields take
-- integers only, and isdst is tested by Python's truth (ADR-0025); os.setlocale knows only C, and
-- gives it for the native locale, ""; a read past what is left reserves no memory for the count;
-- the conformance runner's file access policy, a folder of the script's own, refuses paths that
-- leave it and what reaches outside any folder, while os.execute() finds no shell; and a folder
-- opens for reading on Windows too, as on Linux. Lua 5.5 has no counterpart to compare with, so
-- files.out holds the output written from the standard library spec's io and os sections and the
-- sandbox spec's file access, which the conformance runner compares with what this script prints.

-- show prints how many values it gets and what they are, and fails calls f in a function of its
-- own, so that an error names the line of the call.
local function show(...) print(select("#", ...), ...) end
local function fails(f) show(pcall(f)) end

-- Each file's text holds its object ID, given in the order the IDs are asked for, until it is
-- closed.
local f = io.open("files.txt", "w")
show(tostring(io.stdout), tostring(io.stderr), tostring(f), tostring(io.stdout), string.format("%p", f))
show(f:write("12 3.5 rest"), f:close(), tostring(f))

-- No float stands in for an integer, even one with an integer value, no numeral for a number, and
-- no number for a string; os.exit tests its second argument's truth by Python's rule, which __bool
-- decides.
f = io.open("files.txt")
fails(function() return f:read(2.0) end)
fails(function() return f:seek("set", 2.0) end)
fails(function() return f:setvbuf("full", 2.0) end)
fails(function() return f:seek("set", "2") end)
fails(function() return f:seek(5) end)
fails(function() return f:setvbuf("full", "2") end)
fails(function() return f:setvbuf(5) end)
fails(function() for line in io.lines("files.txt", 2.0) do end end)
fails(function() return io.lines(5) end)
fails(function() return io.open(5) end)
fails(function() return io.open("files.txt", 5) end)
fails(function() return io.input(5) end)
fails(function() return io.output(5.5) end)
fails(function() return io.popen(5) end)
fails(function() return io.popen("echo", 5) end)
fails(function() return loadfile(5) end)
fails(function() return loadfile("files.txt", 5) end)
fails(function() return dofile(5) end)
fails(function() return os.date(5) end)
fails(function() return os.date("%Y", 2.0) end)
fails(function() return os.difftime(2.0, 1) end)
fails(function() return os.difftime("1", 0) end)
fails(function() return os.getenv(5) end)
fails(function() return os.setlocale(5) end)
fails(function() return os.setlocale("C", 5) end)
fails(function() return os.execute(5) end)
fails(function() return os.remove(5) end)
fails(function() return os.rename(5, "moved.txt") end)
fails(function() return os.rename("files.txt", 5) end)
fails(function() return os.exit(2.0) end)
fails(function() return os.exit("1") end)
fails(function() return os.exit(0, setmetatable({}, {__bool = function() error("no truth", 0) end})) end)

-- A count past what is left reads what is left, without making room for the count first.
show(f:read(2, "n"))
show(f:read(1000000000000), f:read(1 << 62), f:close())

-- A date table's fields are integers: a float is an error, as a numeral is, and isdst is tested by
-- Python's truth, so 0 and "" ask for standard time, which UTC is always in.
fails(function() return os.time({year = 2000.0, month = 1, day = 1}) end)
fails(function() return os.time({year = 2000, month = "1", day = 1}) end)
fails(function() return os.time({year = 2000, month = 1, day = 1, hour = 1.5}) end)
show(os.time({year = 2000, month = 1, day = 1, isdst = 0}), os.time({year = 2000, month = 1, day = 1, isdst = ""}))
show(os.time({year = 2000, month = 1, day = 1, isdst = 1}), os.time({year = 2000, month = 1, day = 1, isdst = false}))

-- setlocale knows only C, which it gives for "", the native locale, too.
show(os.setlocale(""), os.setlocale("", "numeric"), os.setlocale("C.UTF-8"), os.setlocale("en_US.UTF-8"))

-- The script's folder is the only one its policy reaches: a path that leaves it, and what reaches
-- outside any folder, are refused, and os.execute() finds no shell.
fails(function() return io.open("../files.txt") end)
fails(function() return io.open("/files.txt", "w") end)
fails(function() return os.remove("../files.txt") end)
fails(function() return os.rename("../files.txt", "moved.txt") end)
fails(function() return os.rename("files.txt", "../moved.txt") end)
fails(function() return io.popen("echo") end)
fails(function() return io.tmpfile() end)
fails(function() return os.tmpname() end)
fails(function() return os.execute("echo") end)
show(os.execute(), os.remove("files.txt"))

-- A folder opens for reading on every target, as glibc's fopen opens one on Linux, though Windows
-- opens no folder as a file: a read gives the system's error, a write fails, a seek gives 0, and
-- the close succeeds; a mode that writes can't open it.
f = io.open(".")
show(f:read(1))
show(f:write("x"))
show(f:seek("cur"), f:seek("set"))
show(f:close())
show(io.open(".", "w"))
show(io.open(".", "a"))
show(io.open(".", "r+"))
