//! The protocol's JSON Schema, committed as `docs/protocol/protocol.schema.json` so clients in
//! any language can be written against it (or have their types generated from it). This checks
//! the committed file matches the types; after changing them,
//! `UPDATE_SCHEMA=1 cargo test -p vs-net-protocol --test schema`.

use vs_net_protocol::{ClientMsg, ServerMsg};

/// Every message: what a client sends, and what the server sends (as JSON text; the binary
/// frames for clients that mirror the simulation aren't part of it).
#[derive(schemars::JsonSchema)]
#[allow(dead_code)]
struct Protocol {
    /// What a client sends.
    client: ClientMsg,
    /// What the server sends.
    server: ServerMsg,
}

#[test]
fn the_committed_schema_is_current() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol/protocol.schema.json");
    let schema = serde_json::to_string_pretty(&schemars::schema_for!(Protocol)).unwrap() + "\n";
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::write(path, &schema).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert!(committed == schema, "docs/protocol/protocol.schema.json is out of date: run UPDATE_SCHEMA=1 cargo test -p vs-net-protocol --test schema");
}
