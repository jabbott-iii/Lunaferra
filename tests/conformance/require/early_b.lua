-- A module of require.lua: requires require.early_a, which stored its table before it required
-- this module, and returns a table that holds it.
local a = require("require.early_a")
return {name = "b", a = a}
