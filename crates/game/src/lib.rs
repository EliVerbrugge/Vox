//! Gameplay for the top-down colony-defense RTS. Each feature is a [`Plugin`]; [`build_app`]
//! decides which are installed.
//!
//! Simulation (fixed schedule) is deterministic and driven only by [`commands::PlayerCommand`]s.
//! Controls (frame schedule) turn input into commands and never touch simulation state.

pub mod bench;
pub mod buildings;
pub mod commands;
pub mod controls;
pub mod daylight;
pub mod determinism;
pub mod draw;
pub mod dynamite;
pub mod effects;
pub mod enemy;
pub mod exchange;
pub mod forge;
pub mod hud;
pub mod keep;
pub mod ladders;
pub mod markets;
pub mod maps;
pub mod materials;
pub mod menu;
pub mod minimap;
pub mod military;
pub mod nav;
pub mod orders;
pub mod players;
pub mod population;
pub mod resources;
pub mod routes;
pub mod rng;
pub mod replica;
pub mod save;
pub mod stats;
pub mod tech;
pub mod trade;
pub mod transport;
pub mod storage;
pub mod turrets;
pub mod water;
pub mod workers;
pub mod workshop;
pub mod world;

// Only the `stutter` benchmark uses these (to time systems); the library doesn't.
#[cfg(feature = "profile")]
use {tracing as _, tracing_subscriber as _};

use bevy_ecs::prelude::*;
use vs_combat::{CombatPlugin, CombatSet};
use vs_core::App;

pub const FIXED_HZ: f32 = 30.0;

/// Ordering of the fixed (simulation) schedule.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum SimSet {
    /// Apply queued player commands.
    Commands,
    /// Units think and move.
    Act,
    /// Removals, nav updates, bookkeeping. (Combat runs between Act and Cleanup.)
    Cleanup,
}

/// Ordering of the frame (presentation) schedule.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSet {
    Controls,
    Draw,
}

/// The standard game: every module installed. Order matters only where a plugin reads
/// resources another inserts at build time (world, then keep, then nav).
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

/// Build the app; `prepare` can add resources the plugins look for (e.g. a world to use
/// instead of generating one, see `replica::build_mirror`).
pub(crate) fn build_with(config: &maps::GameConfig, prepare: impl FnOnce(&mut bevy_ecs::world::World)) -> App {
    let mut app = App::new(FIXED_HZ);
    app.fixed.configure_sets((SimSet::Commands, SimSet::Act, CombatSet, SimSet::Cleanup).chain());
    app.frame.configure_sets((FrameSet::Controls, FrameSet::Draw).chain());

    // Plugins read the config while building (world size, keep size, …).
    app.world.insert_resource(config.clone());
    app.world.init_resource::<players::LocalPlayer>();
    app.world.init_resource::<players::PlayerNames>();
    app.world.init_resource::<players::PlayerPresence>();
    prepare(&mut app.world);
    // A mirror given its world skips what generating one needs (finding the start sites is
    // seconds of work with several players, and it would be on the page's thread).
    let world = if app.world.contains_resource::<replica::ProvidedWorld>() { world::WorldPlugin::provided(config) } else { world::WorldPlugin::for_config(config) };
    app.add_plugin(rng::RngPlugin { seed: 0x5eed_1234 })
        .add_plugin(resources::ResourcesPlugin)
        .add_plugin(world)
        .add_plugin(keep::KeepPlugin)
        .add_plugin(nav::NavPlugin)
        .add_plugin(water::WaterPlugin)
        .add_plugin(CombatPlugin)
        .add_plugin(orders::OrdersPlugin)
        .add_plugin(storage::StoragePlugin)
        .add_plugin(trade::TradePlugin)
        .add_plugin(exchange::ExchangePlugin)
        .add_plugin(dynamite::DynamitePlugin)
        .add_plugin(transport::TransportPlugin)
        .add_plugin(workers::WorkersPlugin)
        .add_plugin(forge::ForgePlugin)
        .add_plugin(turrets::TurretsPlugin)
        .add_plugin(workshop::WorkshopPlugin)
        .add_plugin(buildings::BuildingsPlugin)
        .add_plugin(enemy::EnemyPlugin)
        .add_plugin(military::MilitaryPlugin)
        .add_plugin(stats::StatsPlugin)
        .add_plugin(commands::CommandsPlugin)
        .add_plugin(controls::ControlsPlugin)
        .add_plugin(menu::MenuPlugin)
        .add_plugin(draw::DrawPlugin)
        .add_plugin(daylight::DaylightPlugin)
        .add_plugin(effects::EffectsPlugin)
        .add_plugin(hud::HudPlugin)
        .add_plugin(minimap::MinimapPlugin);
    // Everything generated so far is reproducible from the config; track edits from here on.
    app.world.resource_mut::<vs_voxel::VoxelWorld>().start_tracking();
    app
}
