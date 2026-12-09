-- A module of require.lua: requires itself until three of its runs are under way, printing what
-- each inner require gives, and returns the number of its own run.
_G.depth = _G.depth + 1
local run = _G.depth
if run < 3 then print("inner", require("require.again")) end
return run
