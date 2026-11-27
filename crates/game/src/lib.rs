//! Gameplay. Each feature is a [`Plugin`]; [`build_app`] decides which ones are installed.

pub mod base;
pub mod enemy;
pub mod hud;
pub mod nav;
pub mod player;
pub mod rng;
pub mod world;

use vs_core::App;

pub const FIXED_HZ: f32 = 60.0;

/// The standard game: every module installed. Order matters only where a plugin reads
/// resources another inserts at build time (world first).
pub fn build_app() -> App {
    let mut app = App::new(FIXED_HZ);
    app.add_plugin(rng::RngPlugin { seed: 0x5eed_1234 })
        .add_plugin(world::WorldPlugin::default())
        .add_plugin(base::BasePlugin)
        .add_plugin(nav::NavPlugin)
        .add_plugin(player::PlayerPlugin)
        .add_plugin(enemy::EnemyPlugin)
        .add_plugin(hud::HudPlugin);
    app
}
