//! Recall/heal, doorways, layer-by-layer digging and game over.

use bevy_ecs::entity::Entity;
use bevy_ecs::query::With;
use vs_combat::Health;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_core::{App, SimControl};
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::hud::HudState;
use vs_game::keep::Keep;
use vs_game::nav::{Goal, Navigation};
use vs_game::resources::{STONE, Stockpile};
use vs_game::stats::GameStats;
use vs_game::workers::Worker;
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

fn workers(app: &mut App) -> Vec<Entity> {
    let mut q = app.world.query_filtered::<Entity, With<Worker>>();
    q.iter(&app.world).collect()
}

#[test]
fn recall_shelters_and_heals() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let hurt = workers(&mut app)[0];
    app.world.get_mut::<Health>(hurt).unwrap().hp = 3.0;

    send(&mut app, PlayerCommand::SetRecall(true));
    run(&mut app, 20.0);
    for w in workers(&mut app) {
        assert!(app.world.get::<Worker>(w).unwrap().sheltered, "everyone is inside the keep");
    }
    assert!(app.world.get::<Health>(hurt).unwrap().hp > 9.0, "sheltered workers heal quickly");

    send(&mut app, PlayerCommand::SetRecall(false));
    run(&mut app, 1.0);
    assert!(!app.world.get::<Worker>(hurt).unwrap().sheltered, "sent back out");
}

#[test]
fn doorways_let_workers_through() {
    let mut app = vs_game::build_app();
    app.world.resource_mut::<Stockpile>().0.add(STONE, 60);
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(6, -4), to: IVec2::new(6, -1), height: 3 });
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(6, 1), to: IVec2::new(6, 4), height: 3 });
    send(&mut app, PlayerCommand::BuildDoor { from: IVec2::new(6, 0), to: IVec2::new(6, 0) });
    run(&mut app, 120.0);

    let door = app.world.resource::<Blocks>().door;
    let nav = app.world.resource::<Navigation>();
    let ground = nav.surface_at(IVec2::new(4, 0)).unwrap().y;
    let world = app.world.resource::<VoxelWorld>();
    assert_eq!(world.get(IVec3::new(6, ground, 0)), door, "door built");
    assert_eq!(world.get(IVec3::new(6, ground + 1, 0)), door);

    let from = Vec3::new(4.5, ground as f32, 0.5);
    let path = nav.find_path(from, Goal::Near { column: IVec2::new(8, 0), radius: 0, level: None }).expect("path through the door");
    assert!(path.len() <= 6, "straight through, not around the wall: {} steps", path.len());
}

#[test]
fn deep_digs_go_layer_by_layer() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(12, 3), floor: ground - 4 });
    // While digging, neighbouring columns inside the pit never differ by more than a short step.
    // (x = 7 is the access ramp along the edge nearest the keep; its side is meant to be tall.)
    for _ in 0..12 {
        run(&mut app, 10.0);
        let nav = app.world.resource::<Navigation>();
        for z in -3..3 {
            for x in 8..12 {
                let h = |x: i32, z: i32| nav.surface_at(IVec2::new(x, z)).unwrap().y;
                assert!((h(x, z) - h(x + 1, z)).abs() <= 2 && (h(x, z) - h(x, z + 1)).abs() <= 2, "no shafts at ({x},{z})");
            }
        }
    }
    // Nobody is stuck at the bottom of a hole: every worker can walk back to the keep.
    let keep = app.world.resource::<Keep>().base;
    let bodies: Vec<Vec3> = {
        let mut q = app.world.query_filtered::<&CharacterBody, With<Worker>>();
        q.iter(&app.world).map(|b| b.position).collect()
    };
    let nav = app.world.resource::<Navigation>();
    for p in bodies {
        let goal = Goal::Near { column: IVec2::new(keep.x, keep.z), radius: 3, level: None };
        assert!(nav.find_path(p, goal).is_some(), "worker at {p:?} can get home");
    }
}

#[test]
fn every_preset_map_is_playable() {
    use vs_game::maps::{GameConfig, MapChoice, presets};
    for p in presets() {
        let painted = matches!(p.map, MapChoice::Painted(_));
        let mut app = vs_game::build_app_with(&GameConfig { map: p.map, ..Default::default() });
        run(&mut app, 2.0);
        assert_eq!(workers(&mut app).len(), 6, "{}: workers spawned", p.name);
        let nav = app.world.resource::<Navigation>();
        let keep = app.world.resource::<Keep>().base;
        let home = Goal::Near { column: IVec2::new(keep.x, keep.z), radius: 3, level: None };
        assert!(nav.find_path(Vec3::new(8.5, nav.ground(8.5, 8.5).unwrap() as f32, 8.5), home).is_some(), "{}: keep reachable", p.name);
        if painted && p.name == "Lake Basin" {
            // The painted lake at cell (48, 14) is world (64, -72): it should really be water.
            assert!(nav.is_water(IVec2::new(66, -70)), "painted water becomes water");
        }
    }
}

#[test]
fn soldiers_fight_off_enemies() {
    use vs_game::resources::{FOOD, IRON};
    let mut app = vs_game::build_app();
    {
        let mut s = app.world.resource_mut::<Stockpile>();
        s.0.add(IRON, 20);
        s.0.add(FOOD, 100);
    }
    run(&mut app, 0.5);
    for _ in 0..4 {
        send(&mut app, PlayerCommand::RecruitSoldier);
    }
    run(&mut app, 0.5);
    let mut q = app.world.query_filtered::<(), With<vs_game::military::Soldier>>();
    assert_eq!(q.iter(&app.world).count(), 4, "recruited");
    send(&mut app, PlayerCommand::CallWave);
    run(&mut app, 90.0);
    assert!(app.world.resource::<GameStats>().enemies_killed >= 3, "soldiers killed enemies: {}", app.world.resource::<GameStats>().enemies_killed);
}

#[test]
fn job_orders_have_priorities_caps_and_cancel() {
    use vs_game::orders::Orders;
    use vs_game::workers::Jobs;
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) });
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(9, -1), floor: 0 });
    run(&mut app, 0.2);
    let ids: Vec<u32> = app.world.resource::<Orders>().list.iter().filter(|o| !o.permanent).map(|o| o.id).collect();
    assert_eq!(ids.len(), 2, "one order per command");
    let (dig, chop) = (ids[0], ids[1]); // newest first

    // Pause chopping entirely; digging (lower priority) still gets done.
    send(&mut app, PlayerCommand::CapOrder { order: chop, delta: -100 });
    send(&mut app, PlayerCommand::ShiftOrder { order: dig, delta: 10 });
    // Wood already being carried may still arrive; after that, nothing more.
    run(&mut app, 15.0);
    let wood = app.world.resource::<Stockpile>().0.get(vs_game::resources::WOOD);
    run(&mut app, 30.0);
    assert_eq!(app.world.resource::<Orders>().list.last().map(|o| o.id), Some(dig), "dig moved to the bottom");
    assert_eq!(app.world.resource::<Stockpile>().0.get(vs_game::resources::WOOD), wood, "paused order: no chopping");
    let busy_on_chop = app.world.resource::<Jobs>().board.iter().filter(|(_, j)| j.group == chop && j.claimed_by.is_some()).count();
    assert_eq!(busy_on_chop, 0);

    send(&mut app, PlayerCommand::CancelOrder { order: chop });
    run(&mut app, 0.2);
    assert!(!app.world.resource::<Jobs>().board.iter().any(|(_, j)| j.group == chop), "cancelled order's jobs are gone");
    assert!(app.world.resource::<Orders>().get(chop).is_none());
}

#[test]
fn save_games_round_trip_and_keep_playing() {
    use vs_game::buildings::BuildingKind;
    use vs_game::resources::WOOD;
    let mut app = vs_game::build_app();
    app.world.resource_mut::<Stockpile>().0.add(STONE, 80);
    app.world.resource_mut::<Stockpile>().0.add(WOOD, 80);
    run(&mut app, 0.5);
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(10, 0), floor: ground - 2 });
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(-8, -4), to: IVec2::new(-8, 4), height: 3 });
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(vs_game::turrets::TurretKind::Frost), column: IVec2::new(-6, 8) });
    send(&mut app, PlayerCommand::CallWave);
    run(&mut app, 30.0);

    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(vs_game::save::to_json(&mut loaded.world), json, "saving a loaded game gives the same file");
    assert!(vs_game::save::load_json("{\"nope\":1}").is_err());

    // The loaded game carries on: the half-built work gets finished.
    let dug = |app: &App| app.world.resource::<Navigation>().surface_at(IVec2::new(9, -1)).unwrap().y;
    run(&mut loaded, 120.0);
    assert!(dug(&loaded) <= ground - 2, "dig finished after loading");
    // (Enemies from the early wave may smash it again afterwards, so count completions.)
    assert!(loaded.world.resource::<GameStats>().buildings_built >= 1, "turret finished after loading");
    assert!(workers(&mut loaded).len() >= 5, "workers restored");
}

#[test]
fn losing_the_keep_ends_the_game() {
    let mut app = vs_game::build_app();
    run(&mut app, 1.0);
    app.world.resource_mut::<Keep>().hp = 0.0;
    run(&mut app, 1.0);
    assert!(app.world.resource::<GameStats>().over);
    assert!(app.world.resource::<SimControl>().paused, "simulation stops");
    let rows = app.world.resource::<HudState>().game_over.clone().expect("end screen data");
    assert!(rows.iter().any(|(k, _)| k == "Enemies killed"));
    assert!(rows.iter().any(|(k, _)| k == "Wood gathered"));
}
