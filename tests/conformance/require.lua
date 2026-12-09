-- require and the package library as Lua 5.5 has them: modules that load once, from the files of
-- package.path and from package.preload's loaders, with the name and the loader's data they get;
-- what require stores, true for a module that returns nothing, and what a module stores itself;
-- modules that require each other, by running again or through a table stored first;
-- package.searchpath with each separator; searchers of the script's own; package's fields read
-- through metamethods; and each error a module, a searcher, or a field of package can raise,
-- caught by pcall and printed. The conformance runner compares what this script prints with
-- reference/require.out, which PUC-Rio Lua 5.5.1 printed for its twin, reference/require.lua.
-- The modules are in require/, and the twin's copies of them, word for word, in
-- reference/require/, so a module's file is ./require/<name>.lua under both, from the folder of
-- the script that runs. The script prints no table, whose text holds an object ID here and an
-- address in PUC-Rio (ADR-0019), and gives require no number, which PUC-Rio would convert
-- (ADR-0023). Modules that require each other with no end are left out: both raise
-- C stack overflow, but PUC-Rio's parser reaches the limit first, so its message names the module
-- it was loading (docs/specs/stdlib.md).

-- show prints how many values it gets and what they are, and fails prints what pcall gives for f
-- and its arguments, so that an error names the line of its call. loads counts the runs of each
-- module, and depth the runs of require/again.lua so far.
local function show(...) print(select("#", ...), ...) end
local function fails(f, ...) show(pcall(f, ...)) end
local loads = {}
_G.loads, _G.depth = loads, 0
-- (Here the twin gives PUC-Rio the path, cpath, and searchers that Lunaferra has by default.)

-- The package library's fields: loaded is the registry's table of loaded modules, which holds the
-- libraries, preload starts empty, and searchers holds the preload searcher and the Lua searcher.
show(package.loaded.package == package, package.loaded.string == string, package.loaded._G == _G)
show(next(package.preload), package.path, package.cpath, package.config)
show(#package.searchers, type(package.searchers[0]), type(package.searchers[1]))

-- A module loads once: require runs its file the first time, with the name and the file as the
-- loader's data, stores what it returns in package.loaded, and gives it and the data; later calls
-- give what package.loaded holds, alone. A name is read up to its first zero byte, as C reads it.
local counter, data = require("require.counter")
show(counter.name, counter.data, data, loads.counter)
show(require("require.counter") == counter, loads.counter, package.loaded["require.counter"] == counter)
show(select("#", require("require.counter")), require("require.counter\0tail") == counter, loads.counter)

-- Removing a module from package.loaded makes require run its file again.
package.loaded["require.counter"] = nil
show(require("require.counter") == counter, loads.counter, require("require.counter").data)

-- A module that returns nothing is stored as true; one that returns false is stored as false, and
-- runs again at each require; and one that returns 0 or the empty string runs once.
show(require("require.nothing"))
show(require("require.nothing"), loads.nothing)
show(require("require.falsy"))
show(require("require.falsy"), loads.falsy, package.loaded["require.falsy"])
show(require("require.zero"), require("require.zero"), loads.zero)
show(require("require.empty"), require("require.empty") == "", loads.empty)

-- A module in a folder of its own is the folder's init.lua, and require keeps the first value a
-- module returns.
show(require("require.pkg"))

-- A loader in package.preload gets the name and ":preload:", and comes before a file. A loader
-- gets the name as require got it, though require reads it up to its first zero byte.
package.preload["require.pre"] = function(name, data) loads.pre = (loads.pre or 0) + 1 return string.format("%s and %s", name, data) end
show(require("require.pre"))
show(require("require.pre"), loads.pre)
package.preload["require.cut"] = function(name) return #name end
show(require("require.cut\0off"), package.loaded["require.cut"], package.loaded["require.cut\0off"])
package.preload["require.fails"] = function() return "the preloaded one" end
show(require("require.fails"))
package.preload["require.fails"], package.loaded["require.fails"] = nil, nil

-- A module that sets package.loaded for its name and returns nothing gives what it set, and one
-- that stores its table before it requires another can be required back by the other.
show(require("require.sets_own"))
local a = require("require.early_a")
show(a.name, a.b.name, a.b.a == a, package.loaded["require.early_b"] == a.b)

-- A module that requires itself while it runs runs again, since package.loaded doesn't hold it
-- yet, and each run stores what it returns, so the first run's value is stored last.
show(require("require.again"), package.loaded["require.again"], _G.depth)

-- An error while a module runs, or in its syntax, leaves nothing stored, so the next require tries
-- again.
fails(require, "require.fails")
fails(require, "require.fails")
show(loads.fails, package.loaded["require.fails"])
fails(require, "require.broken")

-- A module that isn't found names each place each searcher looked, from where require was called;
-- a yield while a module runs crosses the call that require makes; and a name must be a string.
fails(require, "require.missing")
local function inner() local module = require("require.missing") end
fails(inner)
show(coroutine.resume(coroutine.create(function() return require("require.yields") end)))
fails(require)

-- The searchers can be called on their own: the preload searcher gives a message for a name that
-- package.preload lacks, and the Lua searcher a function and its file, or the files it tried.
show(package.searchers[0]("require.missing"))
local loader, file = package.searchers[1]("require.counter")
show(type(loader), file, loads.counter)
show(loader("require.counter", file).name, loads.counter)
show(package.searchers[1]("require.missing"))
fails(package.searchers[0])

-- package.searchpath replaces each separator in the name, "." by default, by the directory
-- separator, "/" by default, and each "?" in the path by the name, and gives the first file that
-- opens, or the files it tried. An empty separator replaces nothing, and an empty path names only
-- the empty file. It checks its arguments from the last, as GCC builds PUC-Rio's.
show(package.searchpath("require.counter", package.path))
show(package.searchpath("require_counter", "./?.x;./?.lua", "_"))
show(package.searchpath("require:counter", "./?.lua", ":", "/"))
show(package.searchpath("require.counter", "./?.lua", ""))
show(package.searchpath("a::b", "?;?.x;", "::", "-"))
show(package.searchpath("a", ""))
show(package.searchpath("a", "./require/counter.lua"))
fails(package.searchpath, "a")
fails(package.searchpath, nil, nil, nil, {})

-- A searcher of the script's own comes after the others: a function and data that it gives find
-- a module, a string adds to the message of a module not found, and anything else adds nothing.
-- An error in a searcher stops require.
local function searcher(name)
  if name == "require.custom" then return function(n, d) return string.format("%s with %s", n, d) end, "custom data" end
  if name == "require.raises" then error("the searcher fails") end
  return string.format("no custom module '%s'", name)
end
table.insert(package.searchers, searcher)
table.insert(package.searchers, function() return {} end)
show(require("require.custom"))
fails(require, "require.unknown")
fails(require, "require.raises")
table.remove(package.searchers)
table.remove(package.searchers)

-- require reads package.searchers and package.path at each call, and each must have the right
-- type; an empty list of searchers finds nothing.
local searchers, path = package.searchers, package.path
package.searchers = {}
fails(require, "require.unknown")
package.searchers = "none"
fails(require, "require.unknown")
package.searchers = searchers
package.path = {}
fails(require, "require.unknown")
package.path = "./require/?.lua"
show(require("counter").name, loads.counter)
package.path = path

-- require reads and writes package.loaded, and reads package.preload, through their metamethods.
setmetatable(package.loaded, {__index = function(_, name) if name == "require.virtual" then return "from __index" end end})
show(require("require.virtual"))
setmetatable(package.loaded, {__newindex = function(t, name, value) rawset(t, name, string.format("%s, stored", value)) end})
package.preload["require.stored"] = function() return "returned" end
show(require("require.stored"))
setmetatable(package.loaded, nil)
setmetatable(package.preload, {__index = function() return function(name, data) return string.format("%s from %s", name, data) end end})
show(require("require.anything"))
setmetatable(package.preload, nil)

-- A module may start with a byte order mark and a line that starts with #, which require skips.
show(require("require.marked"))
