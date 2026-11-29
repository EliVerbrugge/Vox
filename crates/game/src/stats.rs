//! Running totals for the end-of-game screen, and ending the game when the keep falls.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, SimControl, Time};

use crate::SimSet;
use crate::enemy::Waves;
use crate::keep::Keep;
use crate::players::PerPlayer;
use crate::resources::{ALL, Stockpile};

/// A player's game so far (in `PerPlayer<GameStats>`).
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GameStats {
    pub workers_trained: u32,
    pub workers_lost: u32,
    pub enemies_killed: u32,
    pub buildings_built: u32,
    pub soldiers_recruited: u32,
    pub soldiers_lost: u32,
    /// Set once the keep has fallen; the simulation is paused from then on.
    pub over: bool,
    /// Simulated seconds survived (frozen at game over).
    pub survived_secs: f32,
}

pub struct StatsPlugin;

impl Plugin for StatsPlugin {
    fn build(&self, app: &mut App) {
        let n = crate::players::count(&app.world);
        app.world.insert_resource(crate::players::PerPlayer::<GameStats>::new(n));
        app.fixed.add_systems(end_game.in_set(SimSet::Cleanup));
    }
}

/// A player is out when their keep falls; the game stops once every player is out.
fn end_game(time: Res<Time>, keeps: Res<PerPlayer<Keep>>, mut stats: ResMut<PerPlayer<GameStats>>, mut sim: ResMut<SimControl>) {
    let mut changed = false;
    for (p, s) in stats.iter_mut() {
        if s.over {
            continue;
        }
        s.survived_secs = time.tick as f32 * time.fixed_dt;
        if keeps.get(p).is_none_or(Keep::destroyed) {
            s.over = true;
            changed = true;
            log::info!("Player {} is out after {:.0}s", p.0, s.survived_secs);
        }
    }
    if changed && stats.0.iter().all(|s| s.over) {
        sim.paused = true;
        log::info!("Game over");
    }
}

/// Label/value rows for the end screen.
pub fn summary(stats: &GameStats, waves: &Waves, stock: &Stockpile, workers_alive: usize) -> Vec<(String, String)> {
    let mins = (stats.survived_secs / 60.0).floor() as u32;
    let secs = (stats.survived_secs % 60.0) as u32;
    let mut rows = vec![
        ("Time survived".to_string(), format!("{mins}:{secs:02}")),
        ("Waves reached".to_string(), waves.wave.to_string()),
        ("Enemies killed".to_string(), stats.enemies_killed.to_string()),
        ("Workers trained".to_string(), stats.workers_trained.to_string()),
        ("Workers lost".to_string(), stats.workers_lost.to_string()),
        ("Workers remaining".to_string(), workers_alive.to_string()),
        ("Buildings built".to_string(), stats.buildings_built.to_string()),
        ("Soldiers recruited".to_string(), stats.soldiers_recruited.to_string()),
        ("Soldiers lost".to_string(), stats.soldiers_lost.to_string()),
    ];
    for (r, name) in ALL {
        rows.push((format!("{name} gathered"), stock.1.get(r).to_string()));
    }
    rows
}
