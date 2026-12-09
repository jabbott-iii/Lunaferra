-- A module of require.lua: counts its runs, and raises an error.
_G.loads.fails = (_G.loads.fails or 0) + 1
error("fails on purpose")
