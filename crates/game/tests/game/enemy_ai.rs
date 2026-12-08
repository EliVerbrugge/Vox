//! Enemy movement: they must reach the keep whatever the player digs.

use crate::support::*;
use vs_core::App;
use vs_core::glam::IVec3;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::keep::Keep;
use vs_game::maps::{EnemySettings, GameConfig};
use vs_voxel::{BlockId, VoxelWorld};

/// A moat `depth` deep around the keep, between square radii `inner..=outer`.
fn dig_moat(app: &mut App, inner: i32, outer: i32, depth: i32) {
    let keep = p0::<Keep>(&app.world).clone();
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
    let hp = p0::<Keep>(&app.world).hp;
    run(&mut app, 300.0);
    let after = p0::<Keep>(&app.world).hp;
    assert!(after < hp, "enemies got out of the moat and reached the keep (keep hp {hp} -> {after})");
}

#[test]
fn waves_come_in_batches_from_neighbouring_corners() {
    use bevy_ecs::query::With;
    use vs_game::enemy::{Enemy, spawn_corners};
    use vs_physics::CharacterBody;
    let mut app = vs_game::build_app_with(&GameConfig { enemies: EnemySettings { first_wave: 8, ..Default::default() }, ..Default::default() });
    run(&mut app, 0.5);
    field_ready(&mut app);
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
    // In batches (of four, for a wave of eight), taking turns at two neighbouring corners.
    let from: Vec<usize> = (0..4).filter(|&i| used[i] > 0).collect();
    assert_eq!(from.len(), 2, "two corners: {used:?}");
    assert!(from.iter().all(|&i| used[i] == 4), "half from each: {used:?}");
    assert!(from[1] - from[0] == 1 || from == [0, 3], "neighbouring corners: {used:?}");
}

/// Start a wave and keep only its archers (the others die on the spot).
fn archers_only(app: &mut App) -> usize {
    use vs_game::enemy::Enemy;
    run(app, 0.5);
    field_ready(app);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    run(app, 4.0);
    let mut q = app.world.query::<(&Enemy, &mut vs_combat::Health)>();
    let mut archers = 0;
    for (e, mut h) in q.iter_mut(&mut app.world) {
        if e.ranged {
            archers += 1;
        } else {
            h.hp = 0.0;
        }
    }
    run(app, 0.2);
    archers
}

#[test]
fn archers_join_the_waves_from_wave_three() {
    let s = EnemySettings::default();
    assert_eq!(s.archers_from, 3);
    let archers = |wave| (0..s.wave_size(wave)).filter(|&n| s.is_archer(wave, n)).count();
    assert_eq!((archers(1), archers(2)), (0, 0), "no archers in the first two waves");
    assert_eq!(archers(3), s.wave_size(3) as usize / 3, "every third enemy of wave 3 is an archer");
    assert_eq!(EnemySettings::LEGACY.archers_from, 0, "older games never get archers");
    // And they do turn up in play.
    let enemies = EnemySettings { first_wave: 6, archers_from: 1, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    assert_eq!(archers_only(&mut app), 2);
}

#[test]
fn archers_shoot_from_a_distance() {
    use bevy_ecs::query::With;
    use vs_game::enemy::{ARCHER_RANGE, Enemy};
    use vs_physics::CharacterBody;
    let enemies = EnemySettings { first_wave: 3, archers_from: 1, health: 500.0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    let friendly_hp = |app: &mut App| {
        let keep = p0::<Keep>(&app.world).hp;
        let mut q = app.world.query_filtered::<&vs_combat::Health, With<vs_game::military::Friendly>>();
        keep + q.iter(&app.world).map(|h| h.hp).sum::<f32>()
    };
    assert_eq!(archers_only(&mut app), 1);
    let before = friendly_hp(&mut app);
    let mut closest = f32::MAX;
    for _ in 0..300 {
        run(&mut app, 1.0);
        let keep = p0::<Keep>(&app.world).clone();
        let mut q = app.world.query_filtered::<&CharacterBody, With<Enemy>>();
        for b in q.iter(&app.world) {
            closest = closest.min(keep.distance_xz(b.position));
        }
    }
    let after = friendly_hp(&mut app);
    assert!(after < before, "the archer hurt something ({before} -> {after})");
    assert!(closest > ARCHER_RANGE * 0.5, "it kept its distance (came within {closest:.1} of the keep)");
}

#[test]
fn sniper_towers_outrange_archers() {
    use vs_core::glam::IVec2;
    use vs_game::buildings::Building;
    use vs_game::turrets::TurretKind;
    assert!(TurretKind::Sniper.base_stats().range > vs_game::enemy::ARCHER_RANGE + 10.0);
    for t in [TurretKind::Bolt, TurretKind::Frost, TurretKind::Blast] {
        assert!(t.base_stats().range < vs_game::enemy::ARCHER_RANGE, "archers outrange {t:?} turrets");
    }
    let enemies = EnemySettings { first_wave: 6, archers_from: 1, damage: 0.0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 40);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::IRON, 10);
    run(&mut app, 0.5);
    let sniper = place_powered_turret(&mut app, TurretKind::Sniper, [IVec2::new(8, 8), IVec2::new(-8, 8), IVec2::new(8, -8), IVec2::new(-8, -8)]).expect("placed");
    run(&mut app, 60.0);
    assert!(complete(&mut app, sniper), "sniper tower built");
    let mut q = app.world.query::<&Building>();
    assert!(q.iter(&app.world).all(|b| b.complete), "and its windmill");
    let archers = archers_only(&mut app);
    assert_eq!(archers, 2);
    let mut cleared = false;
    for _ in 0..300 {
        run(&mut app, 1.0);
        let mut q = app.world.query::<&vs_game::enemy::Enemy>();
        if q.iter(&app.world).count() == 0 {
            cleared = true;
            break;
        }
    }
    assert!(cleared, "the sniper tower shot every archer");
    let mut q = app.world.query::<&vs_game::turrets::TurretMount>();
    assert_eq!(q.iter(&app.world).count(), 1, "and still stands");
}

#[test]
fn enemies_swim_across_a_flooded_moat() {
    let enemies = EnemySettings { first_wave: 6, health: 500.0, archers_from: 0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    dig_moat(&mut app, 7, 9, 5);
    // Fill it to two blocks below the rim.
    let keep = p0::<Keep>(&app.world).clone();
    let water = app.world.resource::<vs_game::world::Blocks>().water;
    {
        let mut vw = app.world.resource_mut::<VoxelWorld>();
        for z in -9..=9i32 {
            for x in -9..=9i32 {
                if x.abs().max(z.abs()) >= 7 {
                    for y in keep.base.y - 5..keep.base.y - 2 {
                        vw.set(IVec3::new(keep.base.x + x, y, keep.base.z + z), water);
                    }
                }
            }
        }
    }
    run(&mut app, 0.5);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    let hp = p0::<Keep>(&app.world).hp;
    run(&mut app, 300.0);
    let after = p0::<Keep>(&app.world).hp;
    assert!(after < hp, "enemies swam the moat and reached the keep (keep hp {hp} -> {after})");
}

#[test]
fn creative_games_have_no_enemies() {
    use bevy_ecs::query::With;
    let mut app = vs_game::build_app_with(&GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    run(&mut app, 240.0);
    let enemies = app.world.query_filtered::<(), With<vs_game::enemy::Enemy>>().iter(&app.world).count();
    assert_eq!(enemies, 0, "no waves in a creative game, called or not");
}

#[test]
fn brutes_come_from_wave_ten_big_and_tough() {
    let s = EnemySettings::default();
    let brutes = |wave| (0..s.wave_size(wave)).filter(|&n| s.is_brute(wave, n)).count();
    assert_eq!(brutes(9), 0, "none before wave 10");
    assert_eq!((brutes(10), brutes(11), brutes(12), brutes(16)), (1, 1, 2, 4), "one from wave 10, another every two waves");
    // One turns up in play, towering over the rest, with far more health.
    let enemies = EnemySettings { first_wave: 3, per_wave: 0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.wave = 9;
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 0.0 };
    }
    run(&mut app, 10.0);
    let mut q = app.world.query::<(&vs_game::enemy::Enemy, &vs_combat::Health, &vs_physics::CharacterBody)>();
    let all: Vec<_> = q.iter(&app.world).map(|(e, h, b)| (e.big, h.max, b.half_extents.y)).collect();
    let big: Vec<_> = all.iter().filter(|e| e.0).collect();
    assert_eq!(big.len(), 1, "one brute in wave 10: {all:?}");
    let normal = all.iter().find(|e| !e.0).expect("others too");
    assert!(big[0].1 > normal.1 * 5.0 && big[0].2 > normal.2 * 1.5, "tougher and taller: {big:?} vs {normal:?}");
}

/// A wave called before the enemies' first field is worked out waits for it (rather than
/// working all of it out in one tick), then comes.
#[test]
fn a_wave_called_early_waits_for_the_field() {
    use vs_game::enemy::Enemy;
    let mut app = vs_game::build_app_with(&GameConfig { enemies: EnemySettings { first_wave: 2, ..Default::default() }, ..Default::default() });
    let enemies = |app: &mut App| app.world.query_filtered::<(), bevy_ecs::query::With<Enemy>>().iter(&app.world).count();
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    run(&mut app, 0.5);
    assert!(!app.world.resource::<vs_game::navigation::Navigation>().field_ready(), "the field takes longer than this");
    assert_eq!(enemies(&mut app), 0, "the wave waits for the field");
    let mut waited = 0.5;
    while !app.world.resource::<vs_game::navigation::Navigation>().field_ready() {
        run(&mut app, 0.5);
        waited += 0.5;
        assert!(waited < 60.0, "the field gets worked out");
    }
    run(&mut app, 2.0);
    assert_eq!(enemies(&mut app), 2, "then the wave comes");
}

#[test]
fn turrets_cannot_shoot_through_the_ground_but_fire_over_walls() {
    use vs_combat::{Health, Hostile, Turret};
    use vs_core::Position;
    use vs_core::glam::Vec3;
    let mut app = vs_game::build_app_with(&GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    // Up in the open air above the keep: a turret, a rock on one side, one of the player's
    // walls on the other, and something to shoot behind each.
    let at = p0::<Keep>(&app.world).base + IVec3::new(0, 30, 0);
    let blocks = *app.world.resource::<vs_game::world::Blocks>();
    {
        let mut vw = app.world.resource_mut::<VoxelWorld>();
        for y in -3..=3 {
            for z in -3..=3 {
                vw.set(at + IVec3::new(3, y, z), blocks.stone);
                vw.set(at + IVec3::new(-3, y, z), blocks.wall);
            }
        }
    }
    let c = at.as_vec3() + Vec3::splat(0.5);
    let stats = vs_game::turrets::TurretKind::Bolt.base_stats();
    app.world.spawn((Turret::new(stats), Position(c)));
    let hidden = app.world.spawn((Hostile, vs_core::NetId(900_001), Position(c + Vec3::X * 6.0), Health::new(1000.0))).id();
    let behind_wall = app.world.spawn((Hostile, vs_core::NetId(900_002), Position(c - Vec3::X * 6.0), Health::new(1000.0))).id();
    run(&mut app, 10.0);
    assert_eq!(app.world.get::<Health>(hidden).unwrap().hp, 1000.0, "nothing was shot through the rock");
    assert!(app.world.get::<Health>(behind_wall).unwrap().hp < 1000.0, "the turret fired over the player's wall");
}

/// A moat around the keep `depth` deep, filled with water up to `below` blocks under the rim.
fn flooded_moat(app: &mut App, depth: i32, below: i32) {
    dig_moat(app, 7, 9, depth);
    let keep = p0::<Keep>(&app.world).clone();
    let water = app.world.resource::<vs_game::world::Blocks>().water;
    let mut vw = app.world.resource_mut::<VoxelWorld>();
    for z in -9..=9i32 {
        for x in -9..=9i32 {
            if x.abs().max(z.abs()) >= 7 {
                for y in keep.base.y - depth..keep.base.y - below {
                    vw.set(IVec3::new(keep.base.x + x, y, keep.base.z + z), water);
                }
            }
        }
    }
}

#[test]
fn enemies_dig_their_way_out_of_a_moat_too_steep_to_climb() {
    let enemies = EnemySettings { first_wave: 6, health: 500.0, archers_from: 0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    // Water four below the rim: too high a bank to haul out of.
    flooded_moat(&mut app, 7, 4);
    run(&mut app, 0.5);
    field_ready(&mut app);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    // (A drop into the moat deeper than six blocks once cut the keep off from the enemies'
    // field: no spawn point had a way to it, and the wave never came.) It comes in two batches.
    run(&mut app, 3.0);
    let mut q = app.world.query_filtered::<(), bevy_ecs::query::With<vs_game::enemy::Enemy>>();
    assert_eq!(q.iter(&app.world).count(), 6, "the whole wave came");
    let hp = p0::<Keep>(&app.world).hp;
    for _ in 0..60 {
        run(&mut app, 5.0);
        if p0::<Keep>(&app.world).hp < hp {
            break;
        }
    }
    let after = p0::<Keep>(&app.world).hp;
    assert!(after < hp, "enemies got out of the moat and reached the keep (keep hp {hp} -> {after})");
}
