-- Precompiled chunks in Lunaferra's own format (ADR-0073): string.dump writes a function as a chunk
-- that starts with the escape byte, Lunaferra, and the format's version, and load reads one back
-- when its mode allows b. A stripped chunk keeps only the lines a function starts and ends on, so
-- its errors read ?:-1:, as PUC-Rio's do. Every chunk is verified as it is read, so one that the
-- reader or the verifier refuses gives PUC-Rio's form of message, name: bad binary format (why),
-- with Lunaferra's own reasons. Lua 5.5 writes chunks of its own format, so chunks.out holds the
-- output written from the bytecode and standard library specs, which the conformance runner
-- compares with what this script prints.

-- A chunk starts with the escape byte, Lunaferra, and version 1, and loads back as a function of
-- the same code with fresh upvalues: the first, whatever its name, is the globals, and any other
-- is nil, so the loaded counter finds a table where its count was.
local function add(a, b) return a + b end
local chunk = string.dump(add)
print(chunk:sub(0, 10) == "\27Lunaferra", chunk:byte(10), load(chunk)(2, 3))
local count = 0
local function counter() nonlocal count count = count + 1 return count end
print(counter(), pcall(load(string.dump(counter))))

-- The mode decides which kinds of chunk load reads.
print(load(chunk, "=c", "b")(4, 5), load(chunk, "=c", "bt")(6, 7))
print(load(chunk, "=c", "t"))
print(load("return 1", "=t", "b"))

-- A stripped function keeps the lines it spans, but not its chunk's name, its lines, or its
-- locals, and an error raised with error gets no position in it.
local function fails()
  local t = nil
  return t.x
end
local stripped = load(string.dump(fails, true))
print(#string.dump(fails, true) < #string.dump(fails))
print(pcall(stripped))
print(pcall(load(string.dump(fails))))
local info = debug.getinfo(stripped, "S")
print(info.source, info.short_src, info.linedefined, info.lastlinedefined)
print(pcall(load(string.dump(function() error("boom") end, true))))

-- Each chunk the reader refuses names its chunk and why.
print(load(chunk:sub(0, 12), "=cut"))
print(load(chunk:sub(0, 12)))
print(load(chunk + "x", "@long.luac"))
print(load("\27Lunaferra\2", "=new"))
print(load("\27Lua", "=puc"))

-- A chunk whose code breaks a rule of the verifier never runs. In a function from the chunk "=x",
-- the first word of code starts at byte 20, and its first byte, the opcode, 93, names none.
local one = string.dump(load("return function() return 1 end", "=x")())
print(load(one:sub(0, 20) + "\x5d" + one:sub(21), "=hostile"))

-- A native function has no code to dump.
print(pcall(string.dump, print))
