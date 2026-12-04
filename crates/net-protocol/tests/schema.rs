//! The protocol's JSON Schema, committed as `docs/protocol/actions.schema.json` so clients in
//! any language can be written against it. This checks the committed file matches the types;
//! after changing them, `UPDATE_SCHEMA=1 cargo test -p vs-net-protocol --test schema`.

use vs_sim::actions::{Action, Plan};
use vs_sim::commands::Answer;

/// Everything a client sends or reads about actions, gathered so the schema lists them all.
#[derive(schemars::JsonSchema)]
#[allow(dead_code)]
struct Protocol {
    /// What a client sends: `ClientMsg::Actions` (with sequence numbers) and `ClientMsg::Plan`.
    action: Action,
    /// The answer to an action (`ServerMsg::Answers`).
    answer: Answer,
    /// The answer to a plan request (`ServerMsg::Planned`).
    plan: Plan,
    /// The whole map as tiles (`ServerMsg::Map`, after `ClientMsg::Watch("Tiles")`).
    map: vs_sim::tiles::Map,
    /// Tiles that changed in a turn (`ServerMsg::Tiles`).
    tiles: vs_sim::tiles::TileChanges,
    /// The game as records (`ServerMsg::State`, after `ClientMsg::Watch("State")`).
    state: vs_sim::view::State,
}

#[test]
fn the_committed_schema_is_current() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol/actions.schema.json");
    let schema = serde_json::to_string_pretty(&schemars::schema_for!(Protocol)).unwrap() + "\n";
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::write(path, &schema).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert!(committed == schema, "docs/protocol/actions.schema.json is out of date: run UPDATE_SCHEMA=1 cargo test -p vs-net-protocol --test schema");
}
