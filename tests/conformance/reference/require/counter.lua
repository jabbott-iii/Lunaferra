-- A module of require.lua: counts its runs, and returns a table of the name and the loader's data
-- that it gets.
local name, data = ...
_G.loads.counter = (_G.loads.counter or 0) + 1
return {name = name, data = data}
