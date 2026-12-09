-- A module of require.lua, require.pkg, as a folder's init.lua: returns two values, of which
-- require keeps the first.
local name, data = ...
return string.format("%s from %s", name, data), "a second value"
