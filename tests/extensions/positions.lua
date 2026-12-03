-- Positions that count from 0 in the base library (ADR-0023): `select(i, ...)` gives the
-- arguments from position i on, and from the end for a negative i, and `ipairs` visits t[0],
-- t[1], and so on, to the first nil. A position is an integer: a numeric string, which PUC-Rio Lua
-- would convert, raises the wrong-type error, and so does a float, even one with an integer value
-- (ADR-0024). The expected output, positions.out, is written from the standard library spec.
-- Until the conformance runner of M2.14 runs it, `crates/stdlib/tests/scripts.rs` does (ADR-0054).

-- select from the start, and past the end.
print(select(0, "a", "b", "c"))
print(select(1, "a", "b", "c"))
print(select(2, "a", "b", "c"))
print(select(3, "a", "b", "c"))
print(select(9, "a", "b", "c"))
print(select(0))

-- select from the end.
print(select(-1, "a", "b", "c"))
print(select(-3, "a", "b", "c"))
print(pcall(select, -4, "a", "b", "c"))
print(select("#", "a", "b"), select("#"))

-- ipairs from 0.
for i, v in ipairs({"a", "b", "c"}) do print(i, v) end
for i, v in ipairs({}) do print(i, v) end
for i, v in ipairs({[0] = "zero", [1] = "one", [3] = "three"}) do print(i, v) end
print(select(2, ipairs({})))

-- A position must be an integer.
print(pcall(select, "1", "a"))
print(pcall(select, 1.0, "a"))
print(pcall(select, 1.5, "a"))
local step = ipairs({})
print(pcall(step, {}, "0"))
print(pcall(step, {}, 0.0))
print(step({"a", "b"}, 0))
