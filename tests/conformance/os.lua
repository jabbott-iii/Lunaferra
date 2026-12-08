-- The os library as Lua 5.5 has it, but for os.execute, os.exit, and os.tmpname: dates written by
-- every conversion and its E and O forms, in local time and in UTC, from times before 1970, near
-- 1970, and at the ends of what a date can hold; date tables from os.date and os.time, whose
-- fields os.time reads, through __index, and normalizes, writing them back through __newindex;
-- difftime, clock, getenv, and setlocale; and each error the arguments can raise, caught by
-- `pcall` and printed. The conformance runner compares what this script prints with
-- reference/os.out, which PUC-Rio Lua 5.5.1 printed for its twin, reference/os.lua, under
-- `TZ=UTC`, as local time is UTC here unless the host's clock gives another zone (ADR-0068). The
-- script prints only the types of the clock's readings, which differ from run to run, passes no
-- float where an integer goes, no number where a string goes, and no string where an integer
-- goes, which PUC-Rio would convert (ADR-0023, ADR-0024, ADR-0068), and asks setlocale only for
-- the locales C and POSIX, the ones Lunaferra knows.

-- show prints how many values it gets and what they are, fails calls f in a function of its own,
-- so that an error names the line of the call, and fields gives a date table's fields in order.
local function show(...) print(select("#", ...), ...) end
local function fails(f) show(pcall(f)) end
local function fields(t) return t.year, t.month, t.day, t.hour, t.min, t.sec, t.yday, t.wday, t.isdst end

-- Each conversion of C99's strftime, in UTC with ! and in local time without it, and each of its E
-- and O forms, which the C locale writes as the plain ones; %c is the default format.
local every = "%a|%A|%b|%B|%c|%C|%d|%D|%e|%F|%g|%G|%h|%H|%I|%j|%m|%M|%n|%p|%r|%R|%S|%t|%T|%u|%U|%V|%w|%W|%x|%X|%y|%Y|%z|%Z|%%"
local modified = "%Ec|%EC|%Ex|%EX|%Ey|%EY|%Od|%Oe|%OH|%OI|%Om|%OM|%OS|%Ou|%OU|%OV|%Ow|%OW|%Oy"
show(os.date(string.format("!%s", every), 0))
show(os.date(every, 0))
show(os.date(string.format("!%s", modified), 1000000000))
show(os.date(modified, 1000000000))
show(os.date(nil, 0), os.date("!%c", -1), os.date("%c", 951782400))
show(os.date("!%x %X %r %p", 43200), os.date("!%I %p", 46800), os.date("!%I", 3600))

-- The week numbers at the turn of years: %U counts weeks from Sunday, %W from Monday, and %V, %G,
-- and %g give the ISO 8601 week, which can belong to the year before or after.
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1104537600))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1104451200))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1230768000))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1262217600))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1325376000))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 1356912000))
show(os.date("!%F %a %j %U %W %V %G %g %u %w", 978220800))

-- Years before 1 and past 9999 keep their sign and every digit, the century and the two-digit year
-- included, and the first year a time can't hold raises an error.
show(os.date("!%Y %C %y %G %g %F %c", -62135596800))
show(os.date("!%Y %C %y %G %g %F %c", -62135596801))
show(os.date("!%Y %C %y %G %g %F %D", -62198755200))
show(os.date("!%Y %C %y %G %g %F %D", -100000000000))
show(os.date("!%Y %C %y %G %g %F %D", 253402300800))
show(os.date("!%Y %C %y %G %g %F %D", 67768036191676799))
show(os.date("!%Y %C %y %G %g %F %D", -67768040609740800))
fails(function() return os.date("!%Y", 67768036191676800) end)
fails(function() return os.date("!%Y", -67768040609740801) end)
fails(function() return os.date("%Y", 1 << 62) end)
fails(function() return os.date("!*t", -(1 << 62)) end)

-- A format keeps its other bytes as they are, zeros included, and *t gives a table; a conversion
-- that C99 doesn't have, a modifier it doesn't allow, and a % at the end are errors that quote the
-- rest of the format, up to a zero.
show((os.date("!a\0b%Y\0", 0):gsub("\0", "<0>")))
show(#os.date(string.rep("%c", 1000), 0), os.date("", 0), os.date("!", 0), os.date("plain", 0))
show(fields(os.date("!*t", 1000000000)))
show(fields(os.date("*t", -1)))
show(fields(os.date("!*t\0ignored", 0)))
fails(function() return os.date("%Q", 0) end)
fails(function() return os.date("%s and more", 0) end)
fails(function() return os.date("%Ez", 0) end)
fails(function() return os.date("%Oa\0rest", 0) end)
fails(function() return os.date("%E", 0) end)
fails(function() return os.date("year %", 0) end)
fails(function() return os.date({}) end)
fails(function() return os.date("%Y", 1.5) end)
fails(function() return os.date("%Y", "now") end)

-- time gives the time of a date table's local date, with 12:00:00 by default, and sets the table's
-- fields to that date's, each in its range; isdst is false in UTC.
local t = {year = 2000, month = 1, day = 1}
show(os.time(t), fields(t))
t = {year = 2000, month = 13, day = 32, hour = 25, min = 61, sec = 61}
show(os.time(t), fields(t))
t = {year = 2000, month = -1, day = -1, hour = -1, min = -1, sec = -1, isdst = false}
show(os.time(t), fields(t))
t = {year = 2000, month = 3, day = 0, hour = 0, isdst = true}
show(os.time(t), fields(t))
t = {year = 1969, month = 12, day = 31, hour = 23, min = 59, sec = 59}
fails(function() return os.time(t) end); show(fields(t))
t = {year = 1, month = 1, day = 1, hour = 0}
show(os.time(t), fields(t))
t = {year = 2147485547, month = 12, day = 31, hour = 23, min = 59, sec = 59}
show(os.time(t), fields(t))
t = {year = -2147481748, month = 1, day = 1, hour = 0}
show(os.time(t), fields(t))
t = {year = 2000, month = 1, day = 1, sec = 2147483647}
show(os.time(t), fields(t))
show(math.type(os.time()), math.type(os.clock()), os.clock() >= 0, type(os.date()), os.date("*t").year > 2000)

-- time reads year, month, day, hour, min, sec, and isdst in that order, through __index, and
-- writes back year, month, day, hour, min, sec, yday, wday, and isdst, through __newindex.
local log = {text = ""}
local given = {year = 2001, month = 2, day = 3, isdst = false}
local proxy = setmetatable({}, {
  __index = function(_, key) log.text = string.format("%s %s", log.text, key); return given[key] end,
  __newindex = function(_, key, value) log.text = string.format("%s %s=%s", log.text, key, tostring(value)) end,
})
show(os.time(proxy), log.text)

-- An error that __index raises for a field, isdst among them, or that __newindex raises for one
-- that time writes back, passes out of time as it is.
fails(function() return os.time(setmetatable({}, {__index = function() error("no field", 0) end})) end)
fails(function() return os.time(setmetatable({}, {__index = function(_, key) if key == "isdst" then error("no isdst", 0) end return given[key] end})) end)
fails(function() return os.time(setmetatable({}, {__index = given, __newindex = function() error("read-only", 0) end})) end)

-- A field that is missing, not an integer, or out of a C int's range once its offset is taken off
-- is an error; time's argument must be a table.
fails(function() return os.time({}) end)
fails(function() return os.time({year = 2000}) end)
fails(function() return os.time({year = 2000, month = 1}) end)
fails(function() return os.time({year = 2000, month = 1, day = 1.5}) end)
fails(function() return os.time({year = 2000, month = "x", day = 1}) end)
fails(function() return os.time({year = 2000, month = 1, day = 1, hour = {}}) end)
fails(function() return os.time({year = 2000, month = 1, day = 1, min = true}) end)
fails(function() return os.time({year = 2147485548, month = 1, day = 1}) end)
fails(function() return os.time({year = -2147481749, month = 1, day = 1}) end)
fails(function() return os.time({year = 2000, month = 2147483649, day = 1}) end)
fails(function() return os.time({year = 2000, month = 1, day = 1, sec = 2147483648}) end)
fails(function() return os.time({year = 2000, month = 1, day = -2147483649}) end)
fails(function() return os.time({year = 2147485547, month = 13, day = 1}) end)
fails(function() return os.time(5) end)

-- difftime gives t2 - t1 as a float, rounded once.
show(os.difftime(10, 5), os.difftime(5, 10), os.difftime(0, 0), os.difftime(1 << 62, -(1 << 62)), os.difftime((1 << 53) + 1, 0))
fails(function() return os.difftime(5) end)
fails(function() return os.difftime(5, 1.5) end)
fails(function() return os.difftime() end)

-- getenv gives a variable's value, or nil; setlocale gives the locale's name, C, or nil for a
-- locale it can't set, and checks the category.
show(os.getenv("LUNAFERRA_UNSET_VARIABLE"), type(os.getenv("PATH")))
show(os.setlocale(), os.setlocale("C"), os.setlocale("POSIX"), os.setlocale(nil, "numeric"), os.setlocale("C", "all"))
show(os.setlocale("xx_YY"), os.setlocale("xx_YY", "time"), os.setlocale(nil, "collate"), os.setlocale(nil, "ctype"), os.setlocale(nil, "monetary"))
fails(function() return os.getenv() end)
fails(function() return os.getenv({}) end)
fails(function() return os.setlocale("C", "bad") end)
fails(function() return os.setlocale({}) end)
