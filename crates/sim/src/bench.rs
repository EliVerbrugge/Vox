//! A busy game for measuring (development aid): extra workers chopping and digging round the
//! keep, a wall going up, and a big wave called early. Shared by the native `stutter`
//! benchmark and the browser's `?bench=busy`.

use vs_core::App;
use vs_core::glam::IVec2;

use crate::commands::{CommandQueue, DesignationKind, PlayerCommand};

/// Set `app` (a game just started) busy: 30 more workers (placed straight away, past the
/// population cap: this is for measuring), goods to train more, orders for all of them, and the
/// first wave called (start the game with a big `first_wave` for a big fight).
pub fn busy(app: &mut App) {
    let me = crate::players::PlayerId(0);
    let keep = app.world.resource::<crate::players::PerPlayer<crate::keep::Keep>>()[me].center();
    for i in 0..30 {
        let at = keep + vs_core::glam::Vec3::new((i % 10) as f32 * 1.5 - 7.0, 0.0, (i / 10) as f32 * 1.5 + 8.0);
        crate::workers::spawn_worker(&mut app.world, me, at);
    }
    crate::storage::add_to_keep(&mut app.world, crate::resources::FOOD, 600);
    crate::storage::add_to_keep(&mut app.world, crate::resources::STONE, 200);
    let ground = app.world.resource::<crate::navigation::Navigation>().surface_at(IVec2::new(14, 0)).map_or(20, |s| s.y);
    let mut q = app.world.resource_mut::<CommandQueue>();
    for _ in 0..30 {
        q.push(PlayerCommand::TrainWorker);
    }
    q.push(PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) });
    q.push(PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-60, 20), max: IVec2::new(0, 80) });
    q.push(PlayerCommand::DigArea { min: IVec2::new(10, -6), max: IVec2::new(20, 6), floor: ground - 3, steps: true });
    q.push(PlayerCommand::DigArea { min: IVec2::new(-24, -6), max: IVec2::new(-12, 6), floor: ground - 2, steps: true });
    q.push(PlayerCommand::BuildWall { from: IVec2::new(-8, 12), to: IVec2::new(8, 12), height: 2, material: crate::materials::Material::StoneWall });
    q.push(PlayerCommand::CallWave);
}

/// The enemies of the biggest game we aim to run well: waves of hundreds (60 enemies a player,
/// then 40 more each wave; archers from the second, brutes from the third). The headless
/// client's `horde` scenario plays them too. (Its speed is pinned, not the default, so a
/// balance change doesn't change the load it measures.)
pub fn horde_enemies() -> crate::maps::EnemySettings {
    crate::maps::EnemySettings { first_wave: 60, per_wave: 40, health: 6.0, health_per_wave: 1.0, archers_from: 2, brutes_from: 3, speed: 3.5, ..Default::default() }
}

/// Workers each player starts with in the horde.
pub const HORDE_WORKERS: u16 = 200;

/// Workers each player starts with in the stress test (the headless client's `stress`): well
/// past the horde, to find where a server runs out.
pub const STRESS_WORKERS: u16 = 500;

/// The biggest game we aim to run well (the browser's `?bench=horde`): eight players in co-op
/// on `map`, 220 units each (200 workers, 20 soldiers) and plenty of goods, waves of hundreds.
pub fn horde_config(map: crate::maps::MapChoice) -> crate::maps::GameConfig {
    let players = 8;
    crate::maps::GameConfig {
        map,
        enemies: horde_enemies(),
        world: crate::maps::WorldSettings::for_players(players),
        players,
        mode: crate::maps::MatchMode::Coop { waves: 50 },
        start_seed: 1,
        start: crate::maps::StartSettings { workers: HORDE_WORKERS, soldiers: 20, goods_times: 20 },
        ..Default::default()
    }
}

/// Set a [`horde_config`] game (just started) busy: every player fells trees round their keep,
/// digs a pit and builds a wall, and calls their wave.
pub fn horde(app: &mut App) {
    let keeps: Vec<IVec2> = app.world.resource::<crate::players::PerPlayer<crate::keep::Keep>>().0.iter().map(|k| {
        let c = k.center();
        IVec2::new(c.x.floor() as i32, c.z.floor() as i32)
    }).collect();
    let nav = app.world.resource::<crate::navigation::Navigation>();
    let grounds: Vec<i32> = keeps.iter().map(|&k| nav.surface_at(k + IVec2::new(15, 0)).map_or(20, |s| s.y)).collect();
    let mut q = app.world.resource_mut::<CommandQueue>();
    for (p, (&k, &ground)) in keeps.iter().zip(&grounds).enumerate() {
        let me = crate::players::PlayerId(p as u8);
        let cmds = [
            PlayerCommand::Designate { kind: DesignationKind::Chop, min: k - IVec2::splat(60), max: k + IVec2::splat(60) },
            PlayerCommand::DigArea { min: k + IVec2::new(10, -6), max: k + IVec2::new(20, 6), floor: ground - 3, steps: true },
            PlayerCommand::BuildWall { from: k + IVec2::new(-14, 16), to: k + IVec2::new(14, 16), height: 2, material: crate::materials::Material::StoneWall },
            PlayerCommand::CallWave,
        ];
        for (i, c) in cmds.into_iter().enumerate() {
            q.push_seq(me, i as u32 + 1, c);
        }
    }
}
