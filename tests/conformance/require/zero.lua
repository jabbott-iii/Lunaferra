-- A module of require.lua: counts its runs, and returns 0.
_G.loads.zero = (_G.loads.zero or 0) + 1
return 0
