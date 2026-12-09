-- A module of require.lua: stores its table in package.loaded before it requires
-- require.early_b, which requires this module back, and returns the table.
local name = ...
local a = {name = "a"}
package.loaded[name] = a
a.b = require("require.early_b")
return a
