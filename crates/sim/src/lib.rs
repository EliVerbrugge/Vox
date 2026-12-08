//! The simulation of the top-down colony-defense RTS, with no drawing, HUD or controls: what a
//! server runs for a multiplayer match, and what the game (`vs-game`) draws and controls.
//! Each feature is a [`Plugin`]; [`build_with`] installs them (and whatever presentation the
//! host adds).
//!
//! Deterministic and driven only by [`commands::PlayerCommand`]s (see AGENTS.md).
//!
//! The engine-facing modules, each one plugin with a short API:
//! - [`physics`]: units walking, swimming, climbing and colliding with the world;
//! - [`players`]: player ids, ownership, per-player state, names, presence, population;
//! - [`navigation`]: the walking graph, path searches (batched, in parallel), flow fields, ladders;
//! - [`world_edits`]: digging, felling trees, building, taking buildings down, refunds;
//! - [`tiles`]: the world as one tile per column, for the protocol (built when first read).

pub mod actions;
pub mod bench;
pub mod buildings;
pub mod commands;
pub mod determinism;
pub mod dynamite;
pub mod effects;
pub mod enemy;
pub mod exchange;
pub mod forge;
pub mod keep;
pub mod markets;
pub mod maps;
pub mod materials;
pub mod military;
pub mod navigation;
pub mod neutrals;
pub mod orders;
pub mod physics;
pub mod players;
pub mod replica;
pub mod rules;
pub mod resources;
pub mod rng;
pub mod routes;
pub mod save;
pub mod stats;
pub mod storage;
pub mod tiles;
pub mod trade;
pub mod transport;
pub mod turrets;
pub mod view;
pub mod vision;
pub mod water;
pub mod workers;
pub mod workshop;
pub mod world;
pub mod world_edits;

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

/// The simulation alone (a server, a determinism check): every simulation module installed.
pub fn build_app() -> App {
    build_app_with(&maps::GameConfig::default())
}

/// [`build_app`] with the given settings (map choice, …).
pub fn build_app_with(config: &maps::GameConfig) -> App {
    build_with(config, |_| {}, |_| {})
}

/// Build the app: `prepare` can add resources the plugins look for (e.g. a world to use instead
/// of generating one, see `replica::ProvidedWorld`); `presentation` installs whatever the host
/// draws and controls the game with (nothing on a server). Order matters only where a plugin
/// reads resources another inserts at build time (world, then keep, then nav).
pub fn build_with(config: &maps::GameConfig, prepare: impl FnOnce(&mut World), presentation: impl FnOnce(&mut App)) -> App {
    let mut app = App::new(FIXED_HZ);
    app.fixed.configure_sets((SimSet::Commands, SimSet::Act, CombatSet, SimSet::Cleanup).chain());

    // Plugins read the config while building (world size, keep size, …).
    app.world.insert_resource(config.clone());
    prepare(&mut app.world);
    app.add_plugin(players::PlayersPlugin);
    app.add_plugin(rules::RulesPlugin);
    // A mirror given its world skips what generating one needs (finding the start sites is
    // seconds of work with several players, and it would be on the page's thread).
    let world = if app.world.contains_resource::<replica::ProvidedWorld>() { world::WorldPlugin::provided(config) } else { world::WorldPlugin::for_config(config) };
    app.add_plugin(rng::RngPlugin { seed: 0x5eed_1234 })
        .add_plugin(resources::ResourcesPlugin)
        .add_plugin(world)
        .add_plugin(keep::KeepPlugin)
        .add_plugin(navigation::NavPlugin)
        .add_plugin(physics::PhysicsPlugin)
        .add_plugin(water::WaterPlugin)
        .add_plugin(CombatPlugin::<turrets::TerrainSight<'static>>::default())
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
        .add_plugin(world_edits::WorldEditsPlugin)
        .add_plugin(enemy::EnemyPlugin)
        .add_plugin(neutrals::NeutralsPlugin)
        .add_plugin(military::MilitaryPlugin)
        .add_plugin(stats::StatsPlugin)
        .add_plugin(commands::CommandsPlugin)
        .add_plugin(effects::EffectsPlugin)
        .add_plugin(tiles::TilesPlugin);
    app.world.init_resource::<vision::Vision>();
    presentation(&mut app);
    // Everything generated so far is reproducible from the config; track edits from here on.
    app.world.resource_mut::<vs_voxel::VoxelWorld>().start_tracking();
    app
}
