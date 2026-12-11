//! Precompiled chunks through the embedding API (ADR-0073): `Chunk::mode` picks the kinds of chunk
//! a host's chunk reads, text by default, whatever `Libraries::BINARY_CHUNKS` grants, and
//! `Libraries::BINARY_CHUNKS` grants `string.dump` and binary `load` to the state's scripts.

use lunaferra::{ChunkMode, Error, Function, Libraries, Lua, Options};

/// Returns a state whose scripts may load and dump precompiled chunks.
fn granted() -> Lua {
    Lua::new(Options::default().libraries(Libraries::SAFE | Libraries::BINARY_CHUNKS))
        .expect("a state")
}

/// Returns the chunk that `string.dump` writes of the function `function`, in a state of its own.
fn dumped(function: &str) -> Vec<u8> {
    granted()
        .load(&format!("return string.dump({function})"))
        .eval()
        .expect("a chunk")
}

#[test]
fn a_hosts_chunk_reads_the_kinds_its_mode_allows() {
    let chunk = dumped("function() return 'compiled' end");
    let mut lua = Lua::new(Options::default()).expect("a state");
    let refused = |kind: &str, mode: &str| {
        Err(Error::Syntax(
            format!("attempt to load a {kind} chunk (mode is '{mode}')").into_bytes(),
        ))
    };
    assert_eq!(lua.load(&chunk).exec(), refused("binary", "t"));
    assert_eq!(
        lua.load(&chunk).mode(ChunkMode::Text).exec(),
        refused("binary", "t")
    );
    assert_eq!(
        lua.load("return 1").mode(ChunkMode::Binary).exec(),
        refused("text", "b")
    );
    assert_eq!(
        lua.load(&chunk).mode(ChunkMode::Binary).eval(),
        Ok("compiled".to_owned())
    );
    for (source, result) in [(&chunk[..], "compiled"), (b"return 'text'", "text")] {
        let function: Function = lua
            .load(source)
            .mode(ChunkMode::TextOrBinary)
            .into_function()
            .expect("the chunk loads");
        assert_eq!(function.call(&mut lua, ()), Ok(result.to_owned()));
    }
    assert_eq!(ChunkMode::default(), ChunkMode::Text);
}

#[test]
fn a_bad_chunk_of_the_hosts_names_its_chunk_and_why() {
    let chunk = dumped("function() end");
    let mut lua = Lua::new(Options::default()).expect("a state");
    assert_eq!(
        lua.load(&chunk[..20])
            .name("=compiled")
            .mode(ChunkMode::Binary)
            .exec(),
        Err(Error::Syntax(
            b"compiled: bad binary format (truncated chunk)".to_vec()
        ))
    );
    // Without a name, a chunk is named after itself, which starts with the byte 27.
    assert_eq!(
        lua.load(&chunk[..20]).mode(ChunkMode::Binary).exec(),
        Err(Error::Syntax(
            b"binary string: bad binary format (truncated chunk)".to_vec()
        ))
    );
}

#[test]
fn only_a_granted_state_has_string_dump_and_binary_load() {
    let chunk = dumped("function() return 'ran' end");
    let source = "local chunk = ... local f, message = load(chunk) \
                  return string.dump != nil, f and f() or message";
    let mut lua = Lua::new(Options::default()).expect("a state");
    assert_eq!(
        lua.load(source)
            .args([lunaferra::Value::String(chunk.clone())])
            .eval(),
        Ok((
            false,
            "attempt to load a binary chunk (mode is 't')".to_owned()
        ))
    );
    let mut lua = granted();
    assert_eq!(
        lua.load(source)
            .args([lunaferra::Value::String(chunk)])
            .eval(),
        Ok((true, "ran".to_owned()))
    );
}
