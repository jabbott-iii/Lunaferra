-- A module of require.lua: counts its runs, and returns false.
_G.loads.falsy = (_G.loads.falsy or 0) + 1
return false
