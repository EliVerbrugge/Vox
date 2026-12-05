//! Running totals for the end-of-game screen, and ending the game when the keep falls: once
//! it's over the simulation stops (`SimControl::paused`; `App::run_tick` then does nothing).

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
    /// Set once the keep has fallen; once every player's game is over the simulation stops.
    pub over: bool,
    /// Simulated seconds survived (frozen at game over).
    pub survived_secs: f32,
    /// Won the match (last keep standing, or a co-op win).
    #[serde(default)]
    pub won: bool,
}

pub struct StatsPlugin;

impl Plugin for StatsPlugin {
    fn build(&self, app: &mut App) {
        let n = crate::players::count(&app.world);
        app.world.insert_resource(crate::players::PerPlayer::<GameStats>::new(n));
        app.fixed.add_systems(end_game.in_set(SimSet::Cleanup));
    }
}

/// A player is out when their keep falls; the game stops once every player is out, or once the
/// match is won ([`crate::maps::MatchMode`]).
fn end_game(
    time: Res<Time>,
    config: Res<crate::maps::GameConfig>,
    keeps: Res<PerPlayer<Keep>>,
    mut waves: ResMut<PerPlayer<Waves>>,
    mut stats: ResMut<PerPlayer<GameStats>>,
    mut sim: ResMut<SimControl>,
) {
    // A finished game (loaded from a save) stays finished.
    if stats.0.iter().all(|s| s.over) {
        sim.paused = true;
        return;
    }
    if let Some(winners) = match_won(&config, &keeps, &waves) {
        for (p, s) in stats.iter_mut() {
            if !s.over {
                s.survived_secs = time.tick as f32 * time.fixed_dt;
            }
            s.over = true;
            s.won = winners.contains(&p);
        }
        for (_, w) in waves.iter_mut() {
            w.phase = crate::enemy::WavePhase::GameOver;
        }
        sim.paused = true;
        log::info!("Match won by {winners:?}");
        return;
    }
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

/// The players who have won the match, once it's decided by its mode (`None`: play on).
pub fn match_won(config: &crate::maps::GameConfig, keeps: &PerPlayer<Keep>, waves: &PerPlayer<Waves>) -> Option<Vec<crate::players::PlayerId>> {
    use crate::maps::MatchMode;
    let standing: Vec<_> = keeps.iter().filter(|(_, k)| !k.destroyed()).map(|(p, _)| p).collect();
    match config.mode {
        MatchMode::Survival => None,
        // (A match of one can't have a last keep standing.)
        // Allies win together: once every keep still standing is on one side, that side wins
        // (with its members whose keeps fell).
        MatchMode::LastKeepStanding => {
            let team = |p: crate::players::PlayerId| crate::military::team_of(config, p);
            let mut sides: Vec<_> = standing.iter().map(|p| team(*p)).collect();
            sides.sort();
            sides.dedup();
            (keeps.len() > 1 && sides.len() <= 1).then(|| match sides.first() {
                Some(&side) => keeps.iter().map(|(p, _)| p).filter(|p| team(*p) == side).collect(),
                None => Vec::new(),
            })
        }
        MatchMode::Coop { waves: n } => {
            let beaten = |p: &crate::players::PlayerId| waves.get(*p).is_some_and(|w| w.wave >= n && w.cleared());
            (n > 0 && !standing.is_empty() && standing.iter().all(beaten)).then_some(standing)
        }
    }
}
