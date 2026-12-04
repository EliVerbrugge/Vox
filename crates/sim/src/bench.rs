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
    q.push(PlayerCommand::DigArea { min: IVec2::new(10, -6), max: IVec2::new(20, 6), floor: ground - 3 });
    q.push(PlayerCommand::DigArea { min: IVec2::new(-24, -6), max: IVec2::new(-12, 6), floor: ground - 2 });
    q.push(PlayerCommand::BuildWall { from: IVec2::new(-8, 12), to: IVec2::new(8, 12), height: 2, material: crate::materials::Material::StoneWall });
    q.push(PlayerCommand::CallWave);
}
