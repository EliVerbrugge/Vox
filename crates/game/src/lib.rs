//! The game the player sees and controls: the simulation (`vs-sim`) plus drawing, the HUD,
//! controls, menus and the minimap. [`build_app`] installs them all. The simulation's modules
//! are re-exported here, so `vs_game::workers` and the like name the same things.
//!
//! Simulation (fixed schedule) is deterministic and driven only by `commands::PlayerCommand`s.
//! Controls (frame schedule) turn input into commands and never touch simulation state.

pub mod chunks;
pub mod controls;
pub mod daylight;
pub mod draw;
pub mod feed;
pub mod hud;
pub mod known;
pub mod menu;
pub mod minimap;
pub mod demons;
pub mod models;
/// The game as the feeds' records tell it (`vs_net_protocol::client`), which the HUD reads.
pub use vs_net_protocol::client as records;
pub mod replica;
pub mod tech;

pub use vs_sim::{
    FIXED_HZ, SimSet, actions, bench, buildings, commands, determinism, dynamite, effects, enemy, exchange, forge, keep, maps, markets, materials, military, navigation, neutrals, orders, physics,
    players, resources, rng, routes, rules, stats, storage, tiles, trade, transport, turrets, view, vision, water, workers, workshop, world_edits,
};

/// The world: `vs_sim::world`, plus the chunk meshes drawn from it.
pub mod world {
    pub use crate::chunks::{ActiveMesher, ChunkRemesher, IncomingMeshes};
    pub use vs_sim::world::*;
}

/// Save games: `vs_sim::save`, loading into the whole game (drawing and controls too).
pub mod save {
    pub use vs_sim::save::*;

    /// A saved game, loaded into the game the player sees and controls.
    pub fn load_json(json: &str) -> Result<vs_core::App, String> {
        load_json_with(json, crate::build_app_with)
    }
}

// Only the `stutter` benchmark uses these (to time systems); the library doesn't.
#[cfg(feature = "profile")]
use {tracing as _, tracing_subscriber as _};

use bevy_ecs::prelude::*;
use vs_core::App;

/// Ordering of the frame (presentation) schedule.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSet {
    Controls,
    Draw,
}

/// The standard game: the simulation and everything that draws and controls it.
pub fn build_app() -> App {
    build_app_with(&maps::GameConfig::default())
}

/// A game with the given settings (map choice, …).
pub fn build_app_with(config: &maps::GameConfig) -> App {
    build_with(config, |_| {})
}

/// [`build_app_with`], controlled by `player` (a multiplayer client): input, HUD and camera are
/// that player's, starting at their keep.
pub fn build_app_as(config: &maps::GameConfig, player: players::PlayerId) -> App {
    let mut app = build_with(config, |world| world.insert_resource(players::LocalPlayer(player)));
    players::set_local(&mut app.world, player);
    app
}

/// Build the game; `prepare` can add resources the plugins look for (e.g. a world to use
/// instead of generating one, see `replica::build_mirror`).
pub(crate) fn build_with(config: &maps::GameConfig, prepare: impl FnOnce(&mut World)) -> App {
    vs_sim::build_with(config, prepare, |app| {
        app.frame.configure_sets((FrameSet::Controls, FrameSet::Draw).chain());
        app.add_plugin(feed::FeedPlugin)
            .add_plugin(chunks::ChunksPlugin)
            .add_plugin(controls::ControlsPlugin)
            .add_plugin(menu::MenuPlugin)
            .add_plugin(draw::DrawPlugin)
            .add_plugin(models::ModelsPlugin)
            .add_plugin(demons::DemonsPlugin)
            .add_plugin(daylight::DaylightPlugin)
            .add_plugin(hud::HudPlugin)
            .add_plugin(minimap::MinimapPlugin);
    })
}
