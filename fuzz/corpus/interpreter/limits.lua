-- Work that ends at the memory limit: a string that doubles on each pass, kept in a list, beside a
-- loop of garbage made on each pass, so the loop collector runs before the limit stops the script.
local keep, s = [], "s"
while true do
  local loop = {}
  loop.loop = loop
  s = s + s
  keep = keep + [s]
end
