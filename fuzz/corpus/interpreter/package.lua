-- The package library with no file access: loaders in package.preload, with the name and data they
-- get and what require stores of what they return; searchers of the program's own, which give
-- loaders, messages, and other values; modules that require themselves; searchpath with each
-- separator; loadlib; and the errors of bad names, a path or list of searchers of the wrong type,
-- a searcher that raises, and package.loaded's metamethods.
package.preload.a = function(name, data) return {name = name, data = data} end
package.preload.none = function() end
package.preload.no = function() return false end
package.preload.again = function(name) _G.depth = (_G.depth or 0) + 1 if _G.depth < 3 then require(name) end return _G.depth end
print(require("a").name, require("a").data, require("none"), require("no"), require("no"), require("again"), require("a\0b").name)
print(pcall(require, "missing"), pcall(require), pcall(require, 1), package.loadlib("x", "y"), pcall(package.loadlib))
print(package.searchpath("a.b.c", "?;?.lua;./?/init.lua"), package.searchpath("a_b", "?.x;", "_", "::"), package.searchpath("a", "", ""))
print(pcall(package.searchpath, nil, nil), pcall(package.searchers[0]), package.searchers[1]("a"), package.searchers[0]("x"))
table.insert(package.searchers, function(name) if name == "made" then return function() return "made" end, 1 end return name end)
table.insert(package.searchers, function() return {} end)
table.insert(package.searchers, function(name) if name == "boom" then error("boom") end end)
print(require("made"), pcall(require, "other"), pcall(require, "boom"))
local searchers, path = package.searchers, package.path
package.searchers = "x" print(pcall(require, "q")) package.searchers = {} print(pcall(require, "q")) package.searchers = searchers
package.path = {} print(pcall(require, "q")) package.path = string.rep("?;", 40) print(pcall(require, "q")) package.path = path
setmetatable(package.loaded, {__index = function(_, k) if k == "v" then return "virtual" end end, __newindex = function(t, k, v) rawset(t, k, "stored") end})
package.preload.w = function() return 1 end
print(require("v"), require("w"), coroutine.wrap(function() return pcall(require, "x") end)())
setmetatable(package.loaded, nil)
