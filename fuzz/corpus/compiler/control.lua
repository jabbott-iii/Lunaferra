local t, n = ...
global count = 0
for i = 0, n do
  local cell = i
  local function read() return cell end
  if i % 2 == 0 then goto next end
  t[i] = read
  ::next::
end
for k, v in t do
  local c <close> = nil
  while v do
    if k is v or k in t then break end
    v = v and not k
  end
end
repeat
  local r = n
  local function stop() nonlocal n n = n - 1 return r end
until stop() <= 0
local function vararg(first, ...rest)
  local s = f'{first!r:>8} {rest}'
  return s, ..., select('#', ...)
end
function fresh()
  print(later)
  later = 1
  return function() return later end
end
return t:method(n < 1, n >= 2.5), vararg(1, 2), fresh()
