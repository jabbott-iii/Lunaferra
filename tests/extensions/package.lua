-- Where package and require differ from PUC-Rio's on purpose (ADR-0070): no C module loads, so
-- package.loadlib gives nil, PUC-Rio's message for a build without dynamic libraries, and
-- "absent", package.cpath is empty, and package.searchers holds the preload searcher and the Lua
-- searcher, at 0 and 1, which require tries from 0; package.path is ./?.lua;./?/init.lua; no
-- number stands in for a string, as a name, as package.path, or as a searcher's message
-- (ADR-0023); and a module is loaded once package.loaded holds neither nil nor false for it, so a
-- module whose value Python's truth calls false loads once (ADR-0026). The conformance runner gives
-- the script a loader of its own folder, which refuses a path that leaves the folder, so such a
-- file reads as missing. Lua 5.5 has no counterpart to compare with, so package.out holds the
-- output written from the standard library spec's package section and the sandbox spec, which the
-- conformance runner compares with what this script prints.

-- show prints how many values it gets and what they are, and fails prints what pcall gives for f
-- and its arguments.
local function show(...) print(select("#", ...), ...) end
local function fails(f, ...) show(pcall(f, ...)) end

-- package.loadlib loads no library, and checks its two arguments, which must be strings.
show(package.loadlib("./library.so", "luaopen_library"))
show(package.loadlib("./library.so", "*"))
fails(package.loadlib)
fails(package.loadlib, "./library.so")
fails(package.loadlib, 1, "luaopen_library")

-- The defaults: the current folder's modules, no C path, and two searchers, from 0.
show(package.path, package.cpath, #package.searchers)
show(type(package.searchers[0]), type(package.searchers[1]), package.searchers[2])
fails(require, "missing")

-- require tries the searchers from 0, so a list with none at 0 finds nothing.
local searchers = package.searchers
package.searchers = {[1] = searchers[0], [2] = searchers[1]}
fails(require, "missing")
package.searchers = searchers

-- No number stands in for a string: not as a name, as package.path, or as a searcher's message,
-- which require leaves out of the message of a module not found.
fails(require, 1)
fails(package.searchpath, 1, "?")
fails(package.searchpath, "a", "?", 1)
local path = package.path
package.path = 5
fails(require, "missing")
package.path = path
table.insert(package.searchers, function() return 42 end)
fails(require, "missing")
table.remove(package.searchers)

-- A module whose value Python's truth calls false, but which is neither nil nor false, loads once.
local loads = {count = 0}
package.preload.empty_table = function() loads.count = loads.count + 1 return {} end
package.preload.empty_list = function() loads.count = loads.count + 1 return list() end
package.preload.zero_float = function() loads.count = loads.count + 1 return 0.0 end
require("empty_table") require("empty_table")
require("empty_list") require("empty_list")
require("zero_float") require("zero_float")
show(loads.count, #package.loaded.empty_list, package.loaded.zero_float)

-- The runner's loader opens the files of the script's folder, and a file outside it isn't there.
show(package.searchpath("package", "./?.lua"))
show(package.searchpath("hello", "../conformance/?.lua"))
