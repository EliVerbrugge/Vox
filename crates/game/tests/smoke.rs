//! Headless runs of the full game, driven only through player commands. Catches ECS access
//! conflicts and logic bugs without a browser or GPU.

use bevy_ecs::query::With;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::commands::{CommandQueue, DesignationKind, PlayerCommand};
use vs_game::enemy::{Enemy, Waves};
use vs_game::keep::Keep;
use vs_game::resources::{STONE, Stockpile, WOOD};
use vs_game::buildings::BuildingKind;
use vs_game::turrets::TurretKind;
use vs_game::world::Blocks;
use vs_physics::CharacterBody;
use vs_voxel::VoxelWorld;

fn run(app: &mut App, seconds: f32) {
    let dt = 1.0 / 60.0;
    for _ in 0..(seconds / dt) as usize {
        app.update(dt);
    }
}

fn send(app: &mut App, c: PlayerCommand) {
    app.world.resource_mut::<CommandQueue>().push(c);
}

#[test]
fn workers_gather_and_build() {
    let mut app = vs_game::build_app();
    run(&mut app, 1.0);
    let stock = |app: &App, r| app.world.resource::<Stockpile>().0.get(r);
    let (wood0, stone0) = (stock(&app, WOOD), stock(&app, STONE));

    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) });
    run(&mut app, 60.0);
    let wood1 = stock(&app, WOOD);
    assert!(wood1 > wood0, "workers should deliver wood: {wood0} -> {wood1}");

    // A short wall next to the keep, built from stockpiled stone.
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(6, -3), to: IVec2::new(6, 3), height: 2 });
    run(&mut app, 60.0);
    let wall = app.world.resource::<Blocks>().wall;
    let world = app.world.resource::<VoxelWorld>();
    let built = (-3..=3)
        .flat_map(|z| (0..80).map(move |y| vs_core::glam::IVec3::new(6, y, z)))
        .filter(|&p| world.get(p) == wall)
        .count();
    assert!(built >= 7, "wall blocks built: {built}");
    assert!(stock(&app, STONE) < stone0 + 50, "stone was spent");

    // Take it down again: blocks disappear and the stone comes back.
    let stone_before = stock(&app, STONE);
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Deconstruct, min: IVec2::new(6, -3), max: IVec2::new(6, 3) });
    run(&mut app, 60.0);
    let world = app.world.resource::<VoxelWorld>();
    let left = (-3..=3)
        .flat_map(|z| (0..80).map(move |y| vs_core::glam::IVec3::new(6, y, z)))
        .filter(|&p| world.get(p) == wall)
        .count();
    assert_eq!(left, 0, "wall fully deconstructed");
    assert!(stock(&app, STONE) >= stone_before + built as u32, "deconstruction refunds stone");
}

#[test]
fn digging_levels_an_area_and_leaves_a_ramp() {
    use vs_game::nav::{Goal, Navigation};
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(7, -3), IVec2::new(12, 3));
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    let floor = ground - 3;
    send(&mut app, PlayerCommand::DigArea { min: lo, max: hi, floor });
    run(&mut app, 240.0);

    let nav = app.world.resource::<Navigation>();
    let mut level = 0;
    let mut ramp = 0;
    for z in lo.y..=hi.y {
        for x in lo.x..=hi.x {
            let h = nav.surface_at(IVec2::new(x, z)).unwrap().y;
            assert!(h >= floor, "never deeper than asked ({x},{z}) = {h}");
            if h == floor {
                level += 1;
            } else {
                ramp += 1;
            }
        }
    }
    assert!(level >= 30, "most of the pit is level at the floor: {level} columns");
    assert!(ramp > 0 && ramp <= 7, "one edge keeps ramp steps: {ramp} columns");

    let pit = vs_core::glam::Vec3::new(11.5, floor as f32, 2.5);
    let out = nav.find_path(pit, Goal::Near { column: IVec2::new(16, 0), radius: 0, level: None });
    assert!(out.is_some(), "a worker can walk out of the pit");
}

#[test]
fn stairs_let_workers_walk_on_walls() {
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, STONE, 60);
    run(&mut app, 0.5);

    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(6, -3), to: IVec2::new(6, 3), height: 3 });
    send(&mut app, PlayerCommand::BuildStairs { from: IVec2::new(10, 0), to: IVec2::new(6, 0) });
    run(&mut app, 90.0);
    assert_eq!(app.world.resource::<vs_game::workers::Jobs>().board.len(), 0, "wall and stairs finished");

    let wall_top = app.world.resource::<vs_game::nav::Navigation>().surface_at(IVec2::new(6, 2)).unwrap().y;
    let worker = {
        let mut q = app.world.query_filtered::<bevy_ecs::entity::Entity, With<vs_game::workers::Worker>>();
        q.iter(&app.world).next().unwrap()
    };
    let id = *app.world.get::<vs_core::NetId>(worker).unwrap();
    send(&mut app, PlayerCommand::MoveUnits { units: vec![id], to: IVec2::new(6, 2) });
    run(&mut app, 25.0);
    let body = app.world.get::<CharacterBody>(worker).unwrap();
    assert!(
        (body.position.y - wall_top as f32).abs() < 0.3 && (body.position.x - 6.5).abs() < 1.6,
        "worker should stand on the wall top (y {wall_top}), is at {:?}",
        body.position
    );
}

#[test]
fn waves_attack_and_turrets_fight() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Frost), column: IVec2::new(5, 5) });
    send(&mut app, PlayerCommand::CallWave);
    run(&mut app, 8.0);
    assert_eq!(app.world.resource::<Waves>().wave, 1);

    let keep = app.world.resource::<Keep>().center();
    let mean_dist = |app: &mut App| -> (usize, f32) {
        let mut q = app.world.query_filtered::<&CharacterBody, With<Enemy>>();
        let d: Vec<f32> = q.iter(&app.world).map(|b| (b.position - keep).length()).collect();
        (d.len(), d.iter().sum::<f32>() / d.len().max(1) as f32)
    };
    let (count, before) = mean_dist(&mut app);
    assert!(count > 0, "enemies should have spawned");
    run(&mut app, 10.0);
    let (_, after) = mean_dist(&mut app);
    assert!(after < before - 5.0, "enemies close in on the keep: {before} -> {after}");

    // Let the wave arrive; the turret and workers' fate don't matter, only that nothing panics
    // and the simulation keeps progressing.
    run(&mut app, 60.0);
}
