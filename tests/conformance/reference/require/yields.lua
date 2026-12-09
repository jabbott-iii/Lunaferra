-- A module of require.lua: yields while it runs, which the call that require makes forbids.
coroutine.yield("from a module")
