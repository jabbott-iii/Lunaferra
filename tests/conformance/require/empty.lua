-- A module of require.lua: counts its runs, and returns the empty string.
_G.loads.empty = (_G.loads.empty or 0) + 1
return ""
