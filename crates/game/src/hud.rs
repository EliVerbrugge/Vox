use std::fmt::Write;

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};
use vs_voxel::BlockRegistry;

use crate::base::Base;
use crate::enemy::{Enemy, WavePhase, Waves};
use crate::player::{Hotbar, Inventory, Player};

/// Text for the platform layer to display. Kept as plain data so the game doesn't depend on
/// any UI technology.
#[derive(Resource, Default)]
pub struct HudState {
    pub status: String,
    pub hotbar: String,
    pub banner: String,
}

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<HudState>();
        app.frame.add_systems(update_hud);
    }
}

fn update_hud(
    mut hud: ResMut<HudState>,
    waves: Res<Waves>,
    base: Res<Base>,
    inv: Res<Inventory>,
    hotbar: Res<Hotbar>,
    reg: Res<BlockRegistry>,
    player: Query<&Player>,
    enemies: Query<(), With<Enemy>>,
) {
    let alive = enemies.iter().count();
    hud.status.clear();
    let _ = write!(hud.status, "Wave {}  ·  Enemies {}  ·  Core {:.0}/{:.0}", waves.wave, alive, base.hp, base.max_hp);

    hud.banner = match waves.phase {
        WavePhase::Intermission { remaining } => format!("Build! Next wave in {:.0}s", remaining.ceil()),
        WavePhase::GameOver => "The core has fallen. Press R to restart".into(),
        _ => String::new(),
    };

    let selected = player.single().map_or(0, |p| p.selected);
    hud.hotbar.clear();
    for (i, &b) in hotbar.slots.iter().enumerate() {
        let n = inv.counts.get(&b).copied().unwrap_or(0);
        let mark = if i == selected { "▶" } else { " " };
        let _ = write!(hud.hotbar, "{mark}{} {} ×{n}   ", i + 1, reg.get(b).name);
    }
}
