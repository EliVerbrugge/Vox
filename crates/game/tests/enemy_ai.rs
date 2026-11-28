//! Enemy movement: they must reach the keep whatever the player digs.

use vs_core::App;
use vs_core::glam::IVec3;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::keep::Keep;
use vs_game::maps::{EnemySettings, GameConfig};
use vs_voxel::{BlockId, VoxelWorld};

fn run(app: &mut App, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        app.update(1.0 / 60.0);
    }
}

/// A moat `depth` deep around the keep, between square radii `inner..=outer`.
fn dig_moat(app: &mut App, inner: i32, outer: i32, depth: i32) {
    let keep = app.world.resource::<Keep>().clone();
    let ground = keep.base.y - 1;
    let mut vw = app.world.resource_mut::<VoxelWorld>();
    for z in -outer..=outer {
        for x in -outer..=outer {
            if x.abs().max(z.abs()) < inner {
                continue;
            }
            for y in ground - depth + 1..=ground + 8 {
                vw.set(keep.base + IVec3::new(x, y - keep.base.y, z), BlockId::AIR);
            }
        }
    }
}

#[test]
fn enemies_climb_out_of_a_moat_around_the_keep() {
    // Tough enemies (nothing here can kill them) that hurt the keep.
    let enemies = EnemySettings { first_wave: 6, health: 500.0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    dig_moat(&mut app, 7, 9, 5);
    run(&mut app, 0.5);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    let hp = app.world.resource::<Keep>().hp;
    run(&mut app, 300.0);
    let after = app.world.resource::<Keep>().hp;
    assert!(after < hp, "enemies got out of the moat and reached the keep (keep hp {hp} -> {after})");
}

#[test]
fn waves_come_from_the_four_corners() {
    use bevy_ecs::query::With;
    use vs_game::enemy::{Enemy, spawn_corners};
    use vs_physics::CharacterBody;
    let mut app = vs_game::build_app_with(&GameConfig { enemies: EnemySettings { first_wave: 8, ..Default::default() }, ..Default::default() });
    run(&mut app, 0.5);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    run(&mut app, 4.8);
    let corners = spawn_corners(app.world.resource::<vs_game::world::WorldBounds>());
    let mut q = app.world.query_filtered::<&CharacterBody, With<Enemy>>();
    let spots: Vec<_> = q.iter(&app.world).map(|b| vs_core::glam::Vec2::new(b.position.x, b.position.z)).collect();
    assert_eq!(spots.len(), 8, "the whole wave spawned");
    let mut used = [0; 4];
    for p in &spots {
        let (i, d) = corners.iter().enumerate().map(|(i, c)| (i, c.distance(*p))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        assert!(d < 70.0, "enemy at {p:?} is near a corner ({d:.0} blocks off)");
        used[i] += 1;
    }
    assert!(used.iter().all(|&n| n == 2), "spread evenly over the corners: {used:?}");
}
