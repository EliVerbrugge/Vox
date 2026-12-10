//! Recall/heal, doorways, layer-by-layer digging and game over.

use crate::support::*;
use bevy_ecs::entity::Entity;
use bevy_ecs::query::With;
use vs_combat::Health;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_core::{App, SimControl};
use vs_game::commands::PlayerCommand;
use vs_game::hud::HudState;
use vs_game::keep::Keep;
use vs_game::navigation::{Goal, Navigation};
use vs_game::resources::{STONE, Stockpile};
use vs_game::stats::GameStats;
use vs_game::workers::Worker;
use vs_game::world::Blocks;
use vs_physics::CharacterBody;
use vs_voxel::VoxelWorld;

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
    vs_game::storage::add_to_keep(&mut app.world, STONE, 60);
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(8, -4), to: IVec2::new(8, -1), height: 3, material: vs_game::materials::Material::StoneWall });
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(8, 1), to: IVec2::new(8, 4), height: 3, material: vs_game::materials::Material::StoneWall });
    send(&mut app, PlayerCommand::BuildDoor { from: IVec2::new(8, 0), to: IVec2::new(8, 0) });
    run(&mut app, 120.0);

    let door = app.world.resource::<Blocks>().door;
    let nav = app.world.resource::<Navigation>();
    let ground = nav.surface_at(IVec2::new(7, 0)).unwrap().y;
    let world = app.world.resource::<VoxelWorld>();
    assert_eq!(world.get(IVec3::new(8, ground, 0)), door, "door built");
    assert_eq!(world.get(IVec3::new(8, ground + 1, 0)), door);

    let from = Vec3::new(6.5, ground as f32, 0.5);
    let path = nav.find_path(from, Goal::Near { column: IVec2::new(10, 0), radius: 0, level: None }).expect("path through the door");
    assert!(path.len() <= 6, "straight through, not around the wall: {} steps", path.len());
}

#[test]
fn deep_digs_go_layer_by_layer() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(12, 3), floor: ground - 4, steps: true });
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
    let keep = p0::<Keep>(&app.world).base;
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
        let keep = p0::<Keep>(&app.world).base;
        let home = Goal::Near { column: IVec2::new(keep.x, keep.z), radius: 3, level: None };
        assert!(nav.find_path(Vec3::new(8.5, nav.ground(8.5, 8.5).unwrap() as f32, 8.5), home).is_some(), "{}: keep reachable", p.name);
        if painted && p.name == "Lake Basin" {
            // The painted lake at cell (48, 14) is world (198, -210) (cells are 12 blocks): it should really be water.
            assert!(nav.is_water(IVec2::new(200, -208)), "painted water becomes water");
        }
    }
}

#[test]
fn soldiers_fight_off_enemies() {
    use vs_game::resources::{FOOD, IRON};
    // On 0.5.0's 768-block map, which this fight was tuned on: its river staggers the enemies'
    // arrival (on the bigger map all four corners reach the keep together).
    let world = vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() };
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { world, ..Default::default() });
    {
        // Goods go into the keep's cellar.
        vs_game::storage::add_to_keep(&mut app.world, IRON, 20);
        vs_game::storage::add_to_keep(&mut app.world, FOOD, 100);
    }
    run(&mut app, 0.5);
    for _ in 0..4 {
        send(&mut app, PlayerCommand::RecruitSoldier);
    }
    run(&mut app, 0.5);
    let mut q = app.world.query_filtered::<(), With<vs_game::military::Soldier>>();
    assert_eq!(q.iter(&app.world).count(), 4, "recruited");
    send(&mut app, PlayerCommand::CallWave);
    // Enemies walk in from the corners of the map (~330 blocks) before the fight starts.
    run(&mut app, 200.0);
    assert!(p0::<GameStats>(&app.world).enemies_killed >= 3, "soldiers killed enemies: {}", p0::<GameStats>(&app.world).enemies_killed);
}

#[test]
fn job_orders_have_priorities_caps_and_cancel() {
    use vs_game::orders::Orders;
    use vs_game::workers::Jobs;
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) });
    // (A big, deep pit that outlasts the test, with room for steps down: a 7x7 rim has 24.)
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(10, -4)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -7), max: IVec2::new(13, -1), floor: ground - 18, steps: true });
    run(&mut app, 0.2);
    let ids: Vec<u32> = p0::<Orders>(&app.world).list.iter().filter(|o| !o.permanent).map(|o| o.id).collect();
    assert_eq!(ids.len(), 2, "one order per command");
    let (dig, chop) = (ids[0], ids[1]); // newest first

    // Pause chopping entirely; digging (lower priority) still gets done.
    send(&mut app, PlayerCommand::CapOrder { order: chop, delta: -100 });
    send(&mut app, PlayerCommand::ShiftOrder { order: dig, delta: 10 });
    // Wood already being carried may still arrive; after that, nothing more.
    run(&mut app, 15.0);
    let wood = p0::<Stockpile>(&app.world).0.get(vs_game::resources::WOOD);
    run(&mut app, 30.0);
    assert_eq!(p0::<Orders>(&app.world).list.last().map(|o| o.id), Some(dig), "dig moved to the bottom");
    assert_eq!(p0::<Stockpile>(&app.world).0.get(vs_game::resources::WOOD), wood, "paused order: no chopping");
    let busy_on_chop = p0::<Jobs>(&app.world).board.iter().filter(|(_, j)| j.group == chop && j.claimed_by.is_some()).count();
    assert_eq!(busy_on_chop, 0);

    send(&mut app, PlayerCommand::CancelOrder { order: chop });
    run(&mut app, 0.2);
    assert!(!p0::<Jobs>(&app.world).board.iter().any(|(_, j)| j.group == chop), "cancelled order's jobs are gone");
    assert!(p0::<Orders>(&app.world).get(chop).is_none());
}

#[test]
fn raising_a_job_moves_workers_to_it_even_when_the_jobs_are_alike() {
    use vs_game::orders::Orders;
    use vs_game::workers::Jobs;
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    // Two digs of the same kind side by side (a worker with a half load digs whatever is near).
    let floor = |app: &App, c: IVec2| app.world.resource::<Navigation>().surface_at(c).unwrap().y - 8;
    let (fa, fb) = (floor(&app, IVec2::new(9, -6)), floor(&app, IVec2::new(9, 4)));
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -9), max: IVec2::new(11, -4), floor: fa, steps: true });
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, 1), max: IVec2::new(11, 6), floor: fb, steps: true });
    run(&mut app, 0.2);
    let ids: Vec<u32> = p0::<Orders>(&app.world).list.iter().filter(|o| !o.permanent).map(|o| o.id).collect();
    let (top, first) = (ids[0], ids[1]); // newest first
    // Nobody kept on either: every worker goes by priority alone.
    for id in [top, first] {
        send(&mut app, PlayerCommand::StaffOrder { order: id, reserved: 0, max: None });
    }
    run(&mut app, 8.0);
    let on = |app: &App, g: u32| p0::<Jobs>(&app.world).board.iter().filter(|(_, j)| j.group == g && j.claimed_by.is_some()).count();
    assert!(on(&app, top) > on(&app, first), "workers on the top dig: {} vs {}", on(&app, top), on(&app, first));
    // Raise the first dig above the other: the workers follow.
    send(&mut app, PlayerCommand::ShiftOrder { order: first, delta: -1 });
    run(&mut app, 5.0);
    assert_eq!(p0::<Orders>(&app.world).list.iter().find(|o| !o.permanent).map(|o| o.id), Some(first));
    assert!(on(&app, first) > on(&app, top), "workers moved to the raised dig: {} vs {}", on(&app, first), on(&app, top));
}

#[test]
fn a_house_with_its_doorway_walled_off_still_gets_its_roof() {
    use vs_game::buildings::BuildingKind;
    use vs_game::resources::WOOD;
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 60);
    vs_game::storage::add_to_keep(&mut app.world, STONE, 20);
    run(&mut app, 0.5);
    let id = place_somewhere(&mut app, BuildingKind::House, [IVec2::new(8, 8), IVec2::new(-9, 8), IVec2::new(8, -9), IVec2::new(-9, -9)]).expect("house placed");
    let origin = buildings(&mut app, BuildingKind::House)[0].1.origin;
    // A wall right across the front, three high: nobody gets in through the doorway (as when
    // the house faces the back of another, or a slope).
    {
        let brick = app.world.resource::<Blocks>().stone_bricks;
        let mut world = app.world.resource_mut::<VoxelWorld>();
        for x in origin.x - 1..=origin.x + 3 {
            for y in 0..3 {
                world.set(IVec3::new(x, origin.y + y, origin.z - 1), brick);
            }
        }
    }
    run(&mut app, 90.0);
    let (_, house) = buildings(&mut app, BuildingKind::House).into_iter().find(|(n, _)| *n == id).unwrap();
    let world = app.world.resource::<VoxelWorld>();
    let missing: Vec<IVec3> = house.blocks.iter().filter(|(p, b)| world.get(*p) != *b).map(|(p, _)| *p - origin).collect();
    assert!(missing.is_empty(), "every block built, roof middle and ridge too; missing {missing:?}");
    assert!(complete(&mut app, id));
}

#[test]
fn save_games_round_trip_and_keep_playing() {
    use vs_game::buildings::BuildingKind;
    use vs_game::resources::WOOD;
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, STONE, 80);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 80);
    run(&mut app, 0.5);
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(10, 0), floor: ground - 2, steps: true });
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(-8, -4), to: IVec2::new(-8, 4), height: 3, material: vs_game::materials::Material::StoneWall });
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(vs_game::turrets::TurretKind::Bolt), column: IVec2::new(-6, 8) });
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
    assert!(p0::<GameStats>(&loaded.world).buildings_built >= 1, "turret finished after loading");
    assert!(workers(&mut loaded).len() >= 5, "workers restored");
}

#[test]
fn losing_the_keep_ends_the_game() {
    let mut app = vs_game::build_app();
    run_with_frames(&mut app, 1.0);
    p0_mut::<Keep>(&mut app.world).hp = 0.0;
    run_with_frames(&mut app, 1.0);
    assert!(p0::<GameStats>(&app.world).over);
    assert!(app.world.resource::<SimControl>().paused, "simulation stops");
    let rows = app.world.resource::<HudState>().game_over.clone().expect("end screen data");
    assert!(rows.iter().any(|(k, _)| k == "Enemies killed"));
    assert!(rows.iter().any(|(k, _)| k == "Wood gathered"));
}

/// A lost game stays as it ended whoever drives it (the worker's single player match, the
/// server's matches: they tick the simulation directly): the clock stands still and nothing
/// moves, also after loading a save of it.
#[test]
fn a_finished_game_stands_still_for_every_driver() {
    use vs_game::replica::{SimCore, ToSim};
    let mut core = SimCore::default();
    let _world = core.handle(ToSim::Start(vs_game::maps::GameConfig::default())).expect("a game");
    let chop = vs_game::actions::Action::Chop { area: vs_game::actions::Rect { min: [-30, -30], max: [30, 30] } };
    core.send(vs_net_protocol::ClientMsg::Actions(vec![(1, chop)]));
    for _ in 0..90 {
        core.run_ticks(1.0 / 30.0);
    }
    p0_mut::<Keep>(&mut core.app().unwrap().world).hp = 0.0;
    for _ in 0..3 {
        core.run_ticks(1.0 / 30.0);
    }
    let snapshot = |app: &mut App| {
        let tick = app.world.resource::<vs_core::Time>().tick;
        let mut q = app.world.query::<(&vs_core::NetId, &vs_physics::CharacterBody)>();
        let mut at: Vec<(u32, [i32; 3])> = q.iter(&app.world).map(|(n, b)| (n.0, (b.position * 100.0).as_ivec3().to_array())).collect();
        at.sort();
        (tick, at)
    };
    let app = core.app().unwrap();
    assert!(p0::<GameStats>(&app.world).over, "the keep fell");
    let ended = snapshot(app);
    assert!(ended.1.len() > 5, "units to watch");
    for _ in 0..300 {
        assert!(!core.run_ticks(1.0 / 30.0), "no ticks run (and none counted)");
    }
    assert_eq!(snapshot(core.app().unwrap()), ended, "ten seconds later: same tick, nobody has moved");
    // A save of it loads finished.
    let json = vs_game::save::to_json(&mut core.app().unwrap().world);
    let mut loaded = vs_game::save::load_json(&json).unwrap();
    let before = snapshot(&mut loaded);
    for _ in 0..300 {
        loaded.run_tick();
    }
    let after = snapshot(&mut loaded);
    assert!(after.0 <= before.0 + 1, "the loaded game stops at once ({} -> {})", before.0, after.0);
    assert_eq!(after.1, before.1, "nobody moves in the loaded game either");
}

#[test]
fn soldiers_defend_their_spot() {
    use vs_game::military::{DEFEND_RADIUS, Soldier};
    use vs_game::resources::{FOOD, IRON};
    // A small, harmless wave: the keep survives and the game keeps running.
    let enemies = vs_game::maps::EnemySettings { first_wave: 3, damage: 0.0, ..Default::default() };
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { enemies, ..Default::default() });
    {
        // Goods go into the keep's cellar.
        vs_game::storage::add_to_keep(&mut app.world, IRON, 20);
        vs_game::storage::add_to_keep(&mut app.world, FOOD, 100);
    }
    run(&mut app, 0.5);
    for _ in 0..3 {
        send(&mut app, PlayerCommand::RecruitSoldier);
    }
    run(&mut app, 0.5);
    let ids: Vec<vs_core::NetId> = {
        let mut q = app.world.query_filtered::<&vs_core::NetId, With<Soldier>>();
        q.iter(&app.world).copied().collect()
    };
    let post = IVec2::new(-10, 6);
    send(&mut app, PlayerCommand::DefendSpot { units: ids, at: post });
    run(&mut app, 15.0);
    let near_post = |app: &mut App, slack: f32| {
        let mut q = app.world.query::<(&Soldier, &CharacterBody)>();
        q.iter(&app.world).all(|(s, b)| {
            let g = s.guard.expect("guarding");
            vs_core::glam::Vec2::new(b.position.x - g.x, b.position.z - g.z).length() < slack
        })
    };
    assert!(near_post(&mut app, 2.5), "soldiers took up their post");
    send(&mut app, PlayerCommand::CallWave);
    run(&mut app, 120.0);
    assert!(near_post(&mut app, DEFEND_RADIUS + 3.0), "fighting stays around the post");
    assert!(!p0::<GameStats>(&app.world).over);
    // A plain move order ends guard duty.
    let ids: Vec<vs_core::NetId> = {
        let mut q = app.world.query_filtered::<&vs_core::NetId, With<Soldier>>();
        q.iter(&app.world).copied().collect()
    };
    send(&mut app, PlayerCommand::MoveUnits { units: ids, to: IVec2::new(4, 4) });
    run(&mut app, 0.2);
    let mut q = app.world.query::<&Soldier>();
    assert!(q.iter(&app.world).all(|s| s.guard.is_none()));
}

#[test]
fn keep_upgrade_unlocks_electricity() {
    use vs_game::buildings::{Building, BuildingKind};
    use vs_game::resources::{IRON, WOOD};
    let mut app = vs_game::build_app();
    {
        // Goods go into the keep's cellar.
        vs_game::storage::add_to_keep(&mut app.world, STONE, 100);
        vs_game::storage::add_to_keep(&mut app.world, WOOD, 100);
        vs_game::storage::add_to_keep(&mut app.world, IRON, 20);
    }
    run(&mut app, 0.5);
    let count = |app: &mut App| {
        let mut q = app.world.query::<&Building>();
        q.iter(&app.world).filter(|b| b.kind == BuildingKind::Windmill).count()
    };
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Windmill, column: IVec2::new(9, -9) });
    run(&mut app, 0.5);
    assert_eq!(count(&mut app), 0, "windmills are locked at level 1");

    let max_hp = p0::<Keep>(&app.world).max_hp;
    send(&mut app, PlayerCommand::UpgradeKeep);
    run(&mut app, 1.0);
    assert!(p0::<Keep>(&app.world).upgrading.is_some(), "upgrade started");
    send(&mut app, PlayerCommand::UpgradeKeep);
    run(&mut app, 50.0);
    let keep = p0::<Keep>(&app.world).clone();
    assert_eq!(keep.level, 2);
    assert!(keep.upgrading.is_none() && keep.max_hp > max_hp);
    let copper = app.world.resource::<Blocks>().copper;
    assert_eq!(app.world.resource::<VoxelWorld>().get(keep.base + IVec3::new(0, keep.height, 0)), copper, "spire built");
    assert!(keep.next_upgrade().is_some_and(|(_, unlocks)| unlocks.contains("logistics")), "next up: logistics");

    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Windmill, column: IVec2::new(9, -9) });
    run(&mut app, 0.5);
    assert_eq!(count(&mut app), 1, "windmill placed after the upgrade");
}

#[test]
fn big_world_with_wide_river_and_islands() {
    use vs_game::maps::WorldSettings;
    let app = vs_game::build_app();
    let s = WorldSettings::default();
    assert_eq!(app.world.resource::<vs_game::world::WorldBounds>().half_chunks, 18, "1152 blocks across");
    assert_eq!(s.river_half_width, WorldSettings::LEGACY.river_half_width * 2.0, "river twice as wide");
    let terrain = vs_game::world::WorldPlugin::default().terrain;
    let (mut islands, mut rocks, mut widest, mut water) = (0, 0, 0, 0);
    for z in -256..256 {
        let mut run_len = 0;
        for x in -60..200 {
            let c = terrain.column(x, z);
            if c.river {
                water += 1;
                run_len += 1;
                widest = widest.max(run_len);
            } else {
                run_len = 0;
            }
            if c.river_distance < s.river_half_width && !c.river {
                if c.rock { rocks += 1 } else { islands += 1 }
            }
        }
    }
    assert!(widest >= 16, "river channel is wide: {widest}");
    assert!(islands > 10 && rocks > 5, "some islands ({islands}) and rocks ({rocks})");
    // (The scan also crosses the east-west river, so compare with how much river it saw.)
    assert!((islands + rocks) * 6 < water, "only occasional: {} island and rock columns in {water} of river", islands + rocks);
}

#[test]
fn clicking_the_keep_opens_its_upgrade_card() {
    use vs_core::{Input, MouseButton};
    use vs_game::controls::{Controls, world_to_screen};
    let mut app = vs_game::build_app();
    app.world.resource_mut::<Input>().viewport = vs_core::glam::Vec2::new(1280.0, 720.0);
    run_with_frames(&mut app, 0.5);
    // Where the keep's middle is on screen.
    let keep = p0::<Keep>(&app.world).clone();
    let at = {
        let rq = app.world.resource::<vs_render::RenderQueue>();
        let input = app.world.resource::<Input>();
        let aspect = input.viewport.x / input.viewport.y;
        world_to_screen(rq.camera.view_proj(aspect), input, keep.center()).expect("keep on screen")
    };
    {
        let mut input = app.world.resource_mut::<Input>();
        input.cursor = at;
        input.press_button(MouseButton::Left);
        input.release_button(MouseButton::Left);
    }
    app.run_frame(1.0 / 60.0, 0.0);
    app.run_frame(1.0 / 60.0, 0.0);
    assert!(app.world.resource::<Controls>().keep_selected, "keep selected");
    let card = app.world.resource::<HudState>().building.clone().expect("card shown");
    assert!(card.name.starts_with("Keep"), "{}", card.name);
    assert!(card.upgrade.is_some() && !card.can_destroy && !card.can_move);
}

#[test]
fn iron_and_gold_deposits_poke_out_of_the_ground() {
    use vs_game::world::OreDeposits;
    let app = vs_game::build_app();
    let deposits = app.world.resource::<OreDeposits>().0.clone();
    let (world, blocks) = (app.world.resource::<VoxelWorld>(), app.world.resource::<Blocks>());
    let gold = deposits.iter().filter(|d| d.gold).count();
    println!("{} deposits, {gold} gold", deposits.len());
    assert!(deposits.len() >= 12 && gold >= 4, "{} deposits, {gold} gold", deposits.len());
    for d in &deposits {
        let ore = if d.gold { blocks.gold_ore } else { blocks.iron_ore };
        assert_eq!(world.get(d.center), ore, "ore on top of the mound at {:?}", d.center);
        assert!(d.remaining(world, blocks) >= 15, "a rich deposit at {:?}", d.center);
        assert!(d.center.x.abs().max(d.center.z.abs()) >= 20, "not on top of the keep");
    }
    // Old worlds stay as they were.
    let legacy = vs_game::build_app_with(&vs_game::maps::GameConfig { world: vs_game::maps::WorldSettings::LEGACY, ..Default::default() });
    assert!(legacy.world.resource::<OreDeposits>().0.is_empty());
}

#[test]
fn every_map_has_iron_and_gold_deposits() {
    use vs_game::maps::{GameConfig, MapChoice, blank_map, presets};
    use vs_game::world::{MIN_GOLD_DEPOSITS, MIN_IRON_DEPOSITS, OreDeposits};
    use vs_voxel::biomes::Biome;
    let mut maps: Vec<(String, MapChoice)> = presets().into_iter().map(|p| (p.name.to_string(), p.map)).collect();
    maps.push(("blank".into(), MapChoice::Painted(blank_map())));
    // Nearly all water: one island of plains. The dice alone would give almost nothing.
    let mut sea = blank_map();
    for z in 0..64 {
        for x in 0..64 {
            sea.set(x, z, Biome::Water);
        }
    }
    sea.paint(32, 32, 12, Biome::Plains);
    maps.push(("island".into(), MapChoice::Painted(sea)));
    for (name, map) in maps {
        let app = vs_game::build_app_with(&GameConfig { map, ..Default::default() });
        let d = app.world.resource::<OreDeposits>().0.clone();
        let (iron, gold) = (d.iter().filter(|d| !d.gold).count(), d.iter().filter(|d| d.gold).count());
        assert!(iron >= MIN_IRON_DEPOSITS && gold >= MIN_GOLD_DEPOSITS, "{name}: {iron} iron, {gold} gold");
        assert!(gold <= iron, "{name}: iron should be more common than gold ({iron} iron, {gold} gold)");
        let (world, blocks) = (app.world.resource::<VoxelWorld>(), app.world.resource::<Blocks>());
        for dep in &d {
            assert!(dep.remaining(world, blocks) > 0, "{name}: deposit at {:?} has ore", dep.center);
        }
    }
}

#[test]
fn sniper_towers_reach_far_but_fire_slowly() {
    use vs_game::turrets::TurretKind;
    let (sniper, frost, blast) = (TurretKind::Sniper.base_stats(), TurretKind::Frost.base_stats(), TurretKind::Blast.base_stats());
    assert!(sniper.range >= 2.0 * blast.range.max(frost.range), "much larger range");
    assert!(sniper.fire_interval >= 2.0 * blast.fire_interval.max(frost.fire_interval), "much slower fire");
    // In play: a tower out at the edge of the keep's clearing picks off enemies long before
    // they reach it.
    use vs_game::buildings::Building;
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig {
        enemies: vs_game::maps::EnemySettings { first_wave: 4, health: 9.0, damage: 0.0, ..Default::default() },
        ..Default::default()
    });
    vs_game::storage::add_to_keep(&mut app.world, STONE, 40);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::IRON, 10);
    run(&mut app, 0.5);
    let sniper = place_powered_turret(&mut app, TurretKind::Sniper, [IVec2::new(8, 8), IVec2::new(-8, 8), IVec2::new(8, -8), IVec2::new(-8, -8)]).expect("placed");
    run(&mut app, 60.0);
    assert!(complete(&mut app, sniper), "sniper tower built");
    let mut q = app.world.query::<&Building>();
    assert!(q.iter(&app.world).all(|b| b.complete), "and its windmill");
    send(&mut app, PlayerCommand::CallWave);
    // Enemies walk in from the map corners (~500 blocks on a 768 map).
    run(&mut app, 260.0);
    assert!(p0::<GameStats>(&app.world).enemies_killed >= 1, "the sniper got kills");
}

#[test]
fn second_keep_upgrade_unlocks_logistics() {
    use vs_game::buildings::{Building, BuildingKind};
    use vs_game::keep::{LOGISTICS_LEVEL, MAX_LEVEL};
    use vs_game::resources::{GOLD, IRON, WOOD};
    let mut app = vs_game::build_app();
    for (r, n) in [(STONE, 100), (WOOD, 120), (IRON, 30), (GOLD, 10)] {
        vs_game::storage::add_to_keep(&mut app.world, r, n);
    }
    p0_mut::<Keep>(&mut app.world).level = vs_game::keep::ELECTRICITY_LEVEL;
    run(&mut app, 0.5);
    let depots = |app: &mut App| {
        let mut q = app.world.query::<&Building>();
        q.iter(&app.world).filter(|b| b.kind == BuildingKind::CartDepot).count()
    };
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::CartDepot, column: IVec2::new(8, 8) });
    run(&mut app, 0.5);
    assert_eq!(depots(&mut app), 0, "cart depots are locked at level 2");

    send(&mut app, PlayerCommand::UpgradeKeep);
    run(&mut app, 50.0);
    let keep = p0::<Keep>(&app.world).clone();
    assert_eq!(keep.level, LOGISTICS_LEVEL);
    assert!(keep.next_upgrade().is_some_and(|(_, unlocks)| unlocks.contains("industry")), "next up: industry");
    assert_eq!(MAX_LEVEL, vs_game::keep::INDUSTRY_LEVEL);
    let planks = app.world.resource::<Blocks>().planks;
    assert_eq!(app.world.resource::<VoxelWorld>().get(keep.base + IVec3::new(0, keep.height + 1, keep.half)), planks, "lookout posts built");

    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::CartDepot, column: IVec2::new(8, 8) });
    run(&mut app, 0.5);
    assert_eq!(depots(&mut app), 1, "cart depot placed after the upgrade");
}

#[test]
fn maps_have_plateaus_caves_and_waterfalls() {
    use vs_game::maps::{GameConfig, WorldSettings};
    use vs_game::world::{TerrainFeatures, WorldPlugin};
    let on = WorldPlugin::default().terrain;
    let off = WorldPlugin::for_config(&GameConfig { world: WorldSettings { terrain_features: 0, ..Default::default() }, ..Default::default() }).terrain;
    // Plateaus: big areas raised well above the plain, with sheer cliffs.
    let (mut raised, mut cliffs) = (0, 0);
    for z in (-250..250).step_by(2) {
        for x in (-250..250).step_by(2) {
            let (a, b) = (on.column(x, z).height, off.column(x, z).height);
            if a >= b + 6 {
                raised += 1;
                if a - on.column(x + 1, z).height >= 6 || a - on.column(x, z + 1).height >= 6 {
                    cliffs += 1;
                }
            }
            if x * x + z * z < 40 * 40 {
                assert_eq!(a, b, "the start area is left alone ({x}, {z})");
            }
        }
    }
    assert!(raised > 2_000 && cliffs > 50, "plateaus: {raised} raised columns, {cliffs} cliff edges");

    let app = vs_game::build_app();
    let f = app.world.resource::<TerrainFeatures>().clone();
    // (Generation 4 has no slope cave mouths: its overhangs are caprock and arches.)
    assert!(f.waterfalls.len() >= 3, "{} waterfalls", f.waterfalls.len());
    let (world, blocks) = (app.world.resource::<VoxelWorld>(), app.world.resource::<Blocks>());
    for w in &f.waterfalls {
        assert_eq!(world.get(*w), blocks.water, "water at the lip of {w:?}");
    }
    // Caves: hollow space well below the surface.
    let mut hollow = 0;
    for z in (-250..250).step_by(4) {
        for x in (-250..250).step_by(4) {
            let top = on.column(x, z).height;
            hollow += (10..top - 4).filter(|&y| world.get(IVec3::new(x, y, z)).is_air()).count();
        }
    }
    // (Generation 6 keeps them out of the mesas' edges: fewer than before.)
    assert!(hollow > 300, "caves underground: {hollow} hollow blocks sampled");
}

#[test]
fn trained_workers_step_out_beside_the_keep_not_onto_it() {
    use vs_game::resources::FOOD;
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, FOOD, 400);
    run(&mut app, 0.5);
    // Train one at a time at different moments (up to the keep's room for 10): each picks a
    // different spot around the keep.
    for _ in 0..4 {
        send(&mut app, PlayerCommand::TrainWorker);
        run(&mut app, 0.37);
    }
    let keep = p0::<Keep>(&app.world).clone();
    let mut q = app.world.query_filtered::<&CharacterBody, With<Worker>>();
    let bodies: Vec<Vec3> = q.iter(&app.world).map(|b| b.position).collect();
    assert_eq!(bodies.len(), 6 + 4);
    for p in bodies {
        assert!(keep.distance_xz(p) > 0.5, "worker at {p:?} is outside the keep's footprint");
        assert!(p.y < keep.base.y as f32 + 1.5, "worker at {p:?} is on the ground, not the roof");
    }
}

#[test]
fn rivers_connect_across_the_map() {
    // The default map's rivers form one network that reaches far: count water columns reachable
    // from the main river, over water only.
    let app = vs_game::build_app();
    let nav = app.world.resource::<Navigation>();
    let (origin, size) = nav.extent();
    let start = (0..size.y as i32).map(|z| IVec2::new(87, origin.y + z)).find(|c| nav.is_water(*c)).expect("the main river");
    let mut seen = std::collections::BTreeSet::from([(start.x, start.y)]);
    let mut todo = vec![start];
    while let Some(c) = todo.pop() {
        for d in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
            let n = c + d;
            if (n - origin).cmpge(IVec2::ZERO).all() && (n - origin).cmplt(size.as_ivec2()).all() && nav.is_water(n) && seen.insert((n.x, n.y)) {
                todo.push(n);
            }
        }
    }
    let (xs, zs): (Vec<i32>, Vec<i32>) = seen.iter().copied().unzip();
    let span_x = xs.iter().max().unwrap() - xs.iter().min().unwrap();
    let span_z = zs.iter().max().unwrap() - zs.iter().min().unwrap();
    assert!(span_x > 500 && span_z > 500, "one river network spans the map both ways: {span_x} x {span_z}");
}

#[test]
fn digs_go_down_a_layer_at_a_time() {
    use vs_game::workers::{Jobs, WorkJob};
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(12, 3), floor: ground - 4, steps: true });
    run(&mut app, 0.2);
    let mut layers_seen = std::collections::BTreeSet::new();
    for _ in 0..240 {
        run(&mut app, 0.5);
        // The layer being worked: the highest block still to dig.
        let Some(layer) = p0::<Jobs>(&app.world).board.iter().filter_map(|(_, j)| if let WorkJob::Dig(p) = j.data { Some(p.y) } else { None }).max() else { break };
        layers_seen.insert(layer);
        let nav = app.world.resource::<Navigation>();
        for z in -3..=3 {
            for x in 8..=12 {
                let s = nav.surface_at(IVec2::new(x, z)).unwrap().y;
                assert!(s >= layer - 1, "column ({x},{z}) dug to {s} while layer {layer} is more than a layer above it");
            }
        }
    }
    assert!(layers_seen.len() >= 3, "went down several layers: {layers_seen:?}");
}

#[test]
fn jobs_keep_their_reserved_workers_and_respect_their_max() {
    use vs_game::orders::Orders;
    use vs_game::workers::Jobs;
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) });
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(6, -6), max: IVec2::new(12, 6), floor: 0, steps: true });
    run(&mut app, 0.2);
    let ids: Vec<u32> = p0::<Orders>(&app.world).list.iter().filter(|o| !o.permanent).map(|o| o.id).collect();
    let (dig, chop) = (ids[0], ids[1]); // newest (digging) on top
    let on = |app: &App, order: u32| p0::<Jobs>(&app.world).board.iter().filter(|(_, j)| j.group == order && j.claimed_by.is_some()).count() as u32;
    // Workers working for an order: on one of its jobs, or carrying its goods back.
    let working_for = |app: &mut App, order: u32| app.world.query::<&Worker>().iter(&app.world).filter(|w| w.order() == order).count() as u32;
    let mut q = app.world.query_filtered::<(), With<Worker>>();
    let workers = q.iter(&app.world).count() as u32;
    assert!(workers >= 4, "enough workers to share ({workers})");

    // Digging is on top and takes everyone, until chopping keeps two.
    run(&mut app, 5.0);
    send(&mut app, PlayerCommand::StaffOrder { order: chop, reserved: 2, max: None });
    run(&mut app, 10.0);
    let n = working_for(&mut app, chop);
    assert!(n >= 2, "two workers moved over to chopping ({n} working for it)");

    // At most one digger: the rest go chopping.
    send(&mut app, PlayerCommand::StaffOrder { order: dig, reserved: 0, max: Some(1) });
    run(&mut app, 10.0);
    assert!(on(&app, dig) <= 1, "digging is held to one ({} on it)", on(&app, dig));
    let n = working_for(&mut app, chop);
    assert!(n + 1 >= workers, "the rest chop ({n} of {workers})");

    // Workers above the max: the max goes up with it.
    send(&mut app, PlayerCommand::StaffOrder { order: dig, reserved: 3, max: Some(1) });
    run(&mut app, 0.2);
    let o = p0::<Orders>(&app.world).get(dig).unwrap().clone();
    assert_eq!((o.reserved, o.cap), (3, Some(3)));
}

#[test]
fn turrets_show_health_get_repaired_and_rebuilt_from_ruins() {
    use vs_game::buildings::{Building, BuildingKind};
    use vs_game::turrets::{Ruin, TurretKind, TurretMount};
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, STONE, 80);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 40);
    run(&mut app, 0.5);
    for column in [IVec2::new(6, -6), IVec2::new(-6, 6), IVec2::new(6, 6)] {
        send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Bolt), column });
        run(&mut app, 0.2);
        if app.world.query::<&Building>().iter(&app.world).count() > 0 {
            break;
        }
    }
    run(&mut app, 40.0);
    let (id, mount) = {
        let mut q = app.world.query::<(&vs_core::NetId, &TurretMount)>();
        let (id, m) = q.iter(&app.world).next().expect("turret built");
        (*id, *m)
    };
    let health = |app: &App| {
        vs_game::turrets::health(&mount, app.world.resource::<vs_game::enemy::BlockDamage>(), app.world.resource::<vs_voxel::BlockRegistry>(), app.world.resource::<Blocks>())
    };
    assert_eq!(health(&app), 1.0);
    // Battered: health drops; workers bring stone and it's as good as new.
    app.world.resource_mut::<vs_game::enemy::BlockDamage>().hit(mount.blocks[0], 4);
    assert!(health(&app) < 1.0);
    send(&mut app, PlayerCommand::RepairBuilding { id });
    run(&mut app, 40.0);
    assert_eq!(health(&app), 1.0, "repaired");

    // The pillar breaks: a ruin is left, which can be rebuilt into a working turret.
    app.world.resource_mut::<VoxelWorld>().set(mount.blocks[1], vs_voxel::BlockId::AIR);
    run(&mut app, 1.0);
    let ruins = |app: &mut App| app.world.query_filtered::<(), With<Ruin>>().iter(&app.world).count();
    let turrets = |app: &mut App| app.world.query::<&TurretMount>().iter(&app.world).count();
    assert_eq!((ruins(&mut app), turrets(&mut app)), (1, 0), "a ruin instead of a turret");
    run(&mut app, 5.0);
    assert_eq!(ruins(&mut app), 1, "the ruin stays until the player decides");
    send(&mut app, PlayerCommand::RebuildBuilding { id });
    run(&mut app, 60.0);
    assert_eq!((ruins(&mut app), turrets(&mut app)), (0, 1), "rebuilt");
}

#[test]
fn doorways_can_be_turned() {
    use vs_game::workers::door_pair;
    let app = vs_game::build_app();
    let nav = app.world.resource::<Navigation>();
    let at = IVec2::new(10, 10);
    assert_eq!(door_pair(nav, at, Some(IVec2::X)), [at, at + IVec2::X]);
    assert_eq!(door_pair(nav, at, Some(IVec2::Y)), [at, at + IVec2::Y]);
    let auto = door_pair(nav, at, None);
    assert_eq!((auto[1] - auto[0]).abs().element_sum(), 1, "two neighbouring columns");
}

#[test]
fn every_map_template_uses_the_current_terrain() {
    for p in vs_game::maps::presets() {
        let config = vs_game::maps::GameConfig { map: p.map, ..Default::default() };
        assert_eq!(config.world.terrain_features, 6, "{} uses terrain generation 6", p.name);
    }
}

#[test]
fn the_keep_houses_ten_and_houses_make_room_for_more() {
    use vs_game::buildings::{Building, BuildingKind};
    use vs_game::resources::{FOOD, WOOD};
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, FOOD, 140);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 40);
    vs_game::storage::add_to_keep(&mut app.world, STONE, 20);
    run(&mut app, 0.5);
    let pop = |app: &mut App| vs_game::players::population::of(&mut app.world, vs_game::players::PlayerId(0));
    assert_eq!(pop(&mut app).cap, 10, "the keep has room for 10");
    // Asking for six more than the six there are: only four fit.
    for _ in 0..6 {
        send(&mut app, PlayerCommand::TrainWorker);
    }
    run(&mut app, 20.0);
    let p = pop(&mut app);
    assert_eq!(p.units + p.queued, 10, "trained up to the cap: {p:?}");
    send(&mut app, PlayerCommand::TrainWorker);
    run(&mut app, 2.0);
    assert_eq!(pop(&mut app).units + pop(&mut app).queued, 10, "no room for an eleventh");

    // A house: five more.
    for column in [IVec2::new(8, 8), IVec2::new(-9, 8), IVec2::new(8, -9), IVec2::new(-9, -9)] {
        send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::House, column });
        run(&mut app, 0.2);
        if app.world.query::<&Building>().iter(&app.world).any(|b| b.kind == BuildingKind::House) {
            break;
        }
    }
    run(&mut app, 60.0);
    assert!(app.world.query::<&Building>().iter(&app.world).any(|b| b.kind == BuildingKind::House && b.complete), "house built");
    assert_eq!(pop(&mut app).cap, 15);
    send(&mut app, PlayerCommand::TrainWorker);
    run(&mut app, 10.0);
    assert_eq!(pop(&mut app).units, 11, "room for more now");
}

#[test]
fn the_tech_tree_lists_every_unlock_once_at_its_keep_level() {
    use vs_game::controls::Tool;
    let tiers = vs_game::tech::tiers(&vs_game::rules::RuleBook::default());
    assert_eq!(tiers.iter().map(|t| t.level).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert!(tiers[0].cost.is_none() && tiers[1..].iter().all(|t| t.cost.is_some()), "upgrades cost something");
    for t in Tool::ALL.iter().filter(|t| **t != Tool::Select) {
        let at: Vec<u8> = tiers.iter().filter(|tier| tier.unlocks.iter().any(|u| u.name == t.name())).map(|tier| tier.level).collect();
        let want = match t {
            Tool::Building(k) => k.keep_level(),
            _ => 1,
        };
        assert_eq!(at, [want], "{} is listed once, at keep level {want}", t.name());
    }
    assert!(tiers[0].unlocks.iter().any(|u| u.name == "Workers") && tiers[2].unlocks.iter().any(|u| u.name == "Boats"));
    assert!(tiers[3].unlocks.iter().any(|u| u.name == "Trade carts") && tiers[3].unlocks.iter().any(|u| u.name == "Blacksmith"));
}

#[test]
fn wooden_walls_cost_wood_and_are_built_from_the_chosen_planks() {
    use vs_game::materials::Material;
    use vs_game::resources::WOOD;
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 40);
    run(&mut app, 0.5);
    let have = |app: &App, r| p0::<Stockpile>(&app.world).0.get(r);
    let (stone, wood) = (have(&app, STONE), have(&app, WOOD));
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(8, -3), to: IVec2::new(8, 3), height: 2, material: Material::DarkPlanks });
    let planks = app.world.resource::<Blocks>().dark_planks;
    let placed = |app: &App| {
        let world = app.world.resource::<VoxelWorld>();
        (-3..=3).flat_map(|z| (0..80).map(move |y| IVec3::new(8, y, z))).filter(|p| world.get(*p) == planks).count() as u32
    };
    for _ in 0..30 {
        run(&mut app, 2.0);
        if placed(&app) >= 14 && p0::<vs_game::workers::Jobs>(&app.world).board.is_empty() {
            break;
        }
    }
    let n = placed(&app);
    assert!(n >= 12, "the wall went up in dark planks: {n} blocks");
    assert_eq!(have(&app, STONE), stone, "no stone spent");
    assert_eq!(have(&app, WOOD), wood - n, "a wood per block");
}

#[test]
fn houses_and_windmills_upgrade_at_keep_level_three() {
    use vs_game::buildings::BuildingKind;
    use vs_game::resources::{IRON, WOOD};
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 150);
    vs_game::storage::add_to_keep(&mut app.world, STONE, 100);
    vs_game::storage::add_to_keep(&mut app.world, IRON, 20);
    p0_mut::<Keep>(&mut app.world).level = vs_game::keep::ELECTRICITY_LEVEL;
    run(&mut app, 0.5);
    let spots = [IVec2::new(8, 8), IVec2::new(-9, 8), IVec2::new(8, -9), IVec2::new(-9, -9)];
    let house = place_somewhere(&mut app, BuildingKind::House, spots).expect("house placed");
    let mill = place_somewhere(&mut app, BuildingKind::Windmill, [IVec2::new(10, -2), IVec2::new(-11, 0), IVec2::new(0, 11), IVec2::new(0, -12)]).expect("windmill placed");
    run(&mut app, 60.0);
    assert!(complete(&mut app, house) && complete(&mut app, mill));
    let cap = vs_game::players::population::of(&mut app.world, vs_game::players::PlayerId(0)).cap;

    // Not before keep level 3.
    send(&mut app, PlayerCommand::UpgradeBuilding { id: house });
    run(&mut app, 1.0);
    let get = |app: &mut App, id| buildings(app, BuildingKind::House).into_iter().chain(buildings(app, BuildingKind::Windmill)).find(|(n, _)| *n == id).unwrap().1;
    assert!(!get(&mut app, house).upgrading, "locked below keep level 3");

    p0_mut::<Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    send(&mut app, PlayerCommand::UpgradeBuilding { id: house });
    send(&mut app, PlayerCommand::UpgradeBuilding { id: mill });
    run(&mut app, 1.0);
    assert!(get(&mut app, house).upgrading && get(&mut app, mill).upgrading);
    run(&mut app, 60.0);
    let (h, m) = (get(&mut app, house), get(&mut app, mill));
    let jobs: Vec<String> = p0::<vs_game::workers::Jobs>(&app.world).board.iter().map(|(_, j)| format!("{:?} g{} c{:?} r{}", j.data, j.group, j.claimed_by, j.retry_at)).collect();
    let world = app.world.resource::<VoxelWorld>();
    let blocks = *app.world.resource::<Blocks>();
    let state: Vec<_> = [&h, &m].iter().map(|b| (b.upgraded, b.upgrading, b.upgrade_blocks(&blocks).iter().map(|(p, blk)| (*p, world.get(*p), *blk)).collect::<Vec<_>>())).collect();
    assert!(h.upgraded && !h.upgrading && m.upgraded, "both upgraded: {state:?} jobs {jobs:?} orders {:?}", p0::<vs_game::orders::Orders>(&app.world).list);
    assert_eq!(vs_game::players::population::of(&mut app.world, vs_game::players::PlayerId(0)).cap, cap + vs_game::players::population::HOUSE_ROOM, "an upgraded house holds 5 more");
    let power = {
        let mut q = app.world.query::<(&vs_core::NetId, &vs_power::PowerNode)>();
        q.iter(&app.world).find(|(n, _)| **n == mill).map(|(_, p)| p.produce).unwrap()
    };
    assert!(power >= 10.0, "an upgraded windmill makes twice the power: {power}");
    // Its new blocks are part of it (they count toward its health) and survive a save.
    assert_eq!(h.blocks.len(), 26 + 3);
    let mut loaded = vs_game::save::load_json(&vs_game::save::to_json(&mut app.world)).unwrap();
    assert!(get(&mut loaded, house).upgraded);
    // Upgrading twice does nothing.
    send(&mut app, PlayerCommand::UpgradeBuilding { id: house });
    run(&mut app, 0.5);
    assert!(!get(&mut app, house).upgrading);
}

#[test]
fn levelling_digs_the_bumps_and_fills_the_hollows() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(7, -12), IVec2::new(12, -7));
    let surface = |app: &App, c: IVec2| app.world.resource::<Navigation>().surface_at(c).unwrap().y;
    let height = surface(&app, IVec2::new(9, -9));
    // A mound two high and a pit two deep in the area.
    {
        let stone = app.world.resource::<Blocks>().stone;
        let mut world = app.world.resource_mut::<VoxelWorld>();
        for y in 0..2 {
            world.set(IVec3::new(8, height + y, -11), stone);
        }
        for x in 10..=11 {
            for z in -9..=-8 {
                for y in 1..=2 {
                    world.set(IVec3::new(x, height - y, z), vs_voxel::BlockId::AIR);
                }
            }
        }
    }
    run(&mut app, 0.5);
    assert!(surface(&app, IVec2::new(8, -11)) > height && surface(&app, IVec2::new(10, -9)) < height);
    send(&mut app, PlayerCommand::LevelArea { min: lo, max: hi, height });
    run(&mut app, 90.0);
    let off: Vec<(IVec2, i32)> = (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).map(|c| (c, surface(&app, c) - height)).filter(|(_, d)| *d != 0).collect();
    assert!(off.is_empty(), "every column at the height: off by {off:?}");
    let earth = app.world.resource::<Blocks>().dirt;
    assert_eq!(app.world.resource::<VoxelWorld>().get(IVec3::new(10, height - 1, -9)), earth, "the pit filled with earth");
}

/// Click a ground column with the building tool: move the cursor there, let the frame find what
/// is under it, then press and release the left button.
fn click_column(app: &mut App, column: IVec2, ctrl: bool) {
    use vs_core::{Input, Key, MouseButton};
    use vs_game::controls::world_to_screen;
    let Some(surface) = app.world.resource::<Navigation>().surface_at(column) else { return };
    let at = {
        let rq = app.world.resource::<vs_render::RenderQueue>();
        let input = app.world.resource::<Input>();
        let aspect = input.viewport.x / input.viewport.y;
        world_to_screen(rq.camera.view_proj(aspect), input, surface.as_vec3() + Vec3::new(0.5, 1.0, 0.5))
    };
    let Some(at) = at else { return };
    app.world.resource_mut::<Input>().cursor = at;
    run_with_frames(app, 0.05);
    {
        let mut input = app.world.resource_mut::<Input>();
        if ctrl {
            input.press_key(Key::Ctrl);
        }
        input.press_button(MouseButton::Left);
        input.release_button(MouseButton::Left);
    }
    run_with_frames(app, 0.1);
    app.world.resource_mut::<Input>().release_key(Key::Ctrl);
}

#[test]
fn ctrl_click_places_building_after_building_without_asking() {
    use vs_core::Input;
    use vs_game::buildings::BuildingKind::House;
    use vs_game::controls::{Controls, Tool};
    let mut app = vs_game::build_app();
    app.world.resource_mut::<Input>().viewport = vs_core::glam::Vec2::new(1280.0, 720.0);
    hold_off_waves(&mut app);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 200);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 100);
    app.world.resource_mut::<Controls>().tool = Tool::Building(House);
    run_with_frames(&mut app, 0.5);
    // Spots spread round the keep (some may be water or trees: any that take a house will do).
    let spots: Vec<IVec2> = [8, 11, 14].into_iter().flat_map(|r| ring(r).into_iter().step_by(5)).collect();

    // A plain click only proposes the house: nothing is built until it's approved.
    let first = spots.iter().copied().find(|c| {
        click_column(&mut app, *c, false);
        app.world.resource::<Controls>().pending.as_ref().is_some_and(|p| p.allowed)
    });
    let first = first.expect("a spot that takes a house");
    assert!(buildings(&mut app, House).is_empty(), "a plain click waits for approval");

    // Ctrl+click places each one at once, and the tool stays selected for the next.
    let mut placed = 0;
    for c in spots.iter().copied().filter(|c| c.distance_squared(first) > 36) {
        click_column(&mut app, c, true);
        placed = buildings(&mut app, House).len();
        if placed == 2 {
            break;
        }
    }
    assert_eq!(placed, 2, "two houses from two Ctrl+clicks");
    let controls = app.world.resource::<Controls>();
    assert_eq!(controls.tool, Tool::Building(House), "the tool stays");
    assert!(controls.pending.is_none(), "no approval bubble left over");
}

#[test]
fn a_level_order_shows_the_earth_it_will_fill_as_blueprints() {
    use vs_game::players::{PerPlayer, PlayerId};
    use vs_game::workers::{Jobs, WorkJob};
    use vs_render::RenderQueue;
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(7, -12), IVec2::new(12, -7));
    let height = app.world.resource::<Navigation>().surface_at(IVec2::new(9, -9)).unwrap().y;
    // Only hollows, so levelling to this height digs nothing and fills the pit.
    {
        let mut world = app.world.resource_mut::<VoxelWorld>();
        for x in 10..=11 {
            for z in -9..=-8 {
                for y in 1..=2 {
                    world.set(IVec3::new(x, height - y, z), vs_voxel::BlockId::AIR);
                }
            }
        }
    }
    run(&mut app, 0.5);
    // See-through draws queued by one frame (the headless queue is never drained, so start it
    // empty).
    let ghosts = |app: &mut App| {
        app.world.resource_mut::<RenderQueue>().discard_frame();
        app.update(1.0 / 60.0);
        app.world.resource::<RenderQueue>().ghost_count()
    };
    assert_eq!(ghosts(&mut app), 0, "nothing planned yet");
    send(&mut app, PlayerCommand::LevelArea { min: lo, max: hi, height });
    ghosts(&mut app); // (the command runs on this frame's tick)
    let shown = ghosts(&mut app);
    let (digs, fills) = app.world.resource::<PerPlayer<Jobs>>()[PlayerId(0)].board.iter().fold((0, 0), |(d, f), (_, j)| match j.data {
        WorkJob::Dig(_) => (d + 1, f),
        WorkJob::Construct(..) => (d, f + 1),
        _ => (d, f),
    });
    assert!(fills >= 4 && digs == 0, "a pit to fill: {fills} fills, {digs} digs");
    assert_eq!(shown, fills, "every block to fill is drawn as a blueprint");
}

#[test]
fn cancelling_a_recall_sends_workers_still_walking_back_to_work_not_into_the_keep() {
    use vs_game::workers::{Task, Worker};
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    run(&mut app, 1.0);
    // One worker well away from the keep.
    let id = {
        let mut q = app.world.query_filtered::<(Entity, &mut vs_physics::CharacterBody), With<Worker>>();
        let (e, mut body) = q.iter_mut(&mut app.world).next().expect("a worker");
        body.position += Vec3::new(40.0, 3.0, 0.0);
        e
    };
    run(&mut app, 2.0);
    let state = |app: &App| {
        let w = app.world.get::<Worker>(id).unwrap();
        (w.task, w.sheltered)
    };
    send(&mut app, PlayerCommand::SetRecall(true));
    run(&mut app, 0.5);
    assert_eq!(state(&app), (Task::Recall, false), "on its way to the keep");
    send(&mut app, PlayerCommand::SetRecall(false));
    for _ in 0..40 {
        run(&mut app, 0.25);
        let (task, sheltered) = state(&app);
        assert!(!sheltered && task != Task::Recall, "cancelled: not heading into the keep ({task:?}, sheltered {sheltered})");
    }
}

/// A patch of dirt `w` by `d` columns at `at` on the ground, each block a dig job (no order,
/// so workers weigh them by cost alone). Returns the jobs' ids.
fn post_dirt_digs(app: &mut App, at: IVec2, w: i32, d: i32) -> Vec<vs_jobs::JobId> {
    use vs_game::players::{PerPlayer, PlayerId};
    use vs_game::workers::{Jobs, WorkJob};
    // (Dirt, not stone: digging it gives nothing to carry home, so the digger stays free.)
    let stone = app.world.resource::<Blocks>().dirt;
    let columns: Vec<IVec2> = (0..d).flat_map(|z| (0..w).map(move |x| IVec2::new(at.x + x, at.y + z))).collect();
    // A level slab of dirt as high as the highest ground under the patch: one layer to dig, all
    // at the same height (workers clear a layer before going deeper).
    let top = columns.iter().map(|c| app.world.resource::<Navigation>().surface_at(*c).unwrap().y).max().unwrap();
    let mut cells = Vec::new();
    for c in &columns {
        let ground = app.world.resource::<Navigation>().surface_at(*c).unwrap().y;
        for y in ground..=top {
            app.world.resource_mut::<VoxelWorld>().set(IVec3::new(c.x, y, c.y), stone);
        }
        cells.push(IVec3::new(c.x, top, c.y));
    }
    run(app, 0.5);
    let mut jobs = app.world.resource_mut::<PerPlayer<Jobs>>();
    cells.iter().map(|c| jobs[PlayerId(0)].board.post(WorkJob::Dig(*c), c.as_vec3() + Vec3::splat(0.5))).collect()
}

/// Put one worker (the last the loop reaches, so not the one that would win by going first)
/// next to `near`; returns its agent id and where the others stand.
fn worker_beside(app: &mut App, near: IVec2) -> (u64, Vec<Vec3>) {
    use vs_game::workers::Worker;
    let spot = app.world.resource::<Navigation>().surface_at(near).unwrap();
    let mut q = app.world.query_filtered::<(&mut vs_physics::CharacterBody, &vs_core::NetId), With<Worker>>();
    let mut all: Vec<_> = q.iter_mut(&mut app.world).collect();
    let (mut body, id) = all.pop().expect("workers");
    body.position = spot.as_vec3() + Vec3::new(0.5, 2.0, 0.5);
    let me = id.0 as u64;
    let others = all.iter().map(|(b, _)| b.position).collect();
    (me, others)
}

#[test]
fn a_job_goes_to_the_idle_worker_beside_it_not_the_first_one_the_loop_reaches() {
    use vs_game::players::{PerPlayer, PlayerId};
    use vs_game::workers::Jobs;
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    run(&mut app, 1.0);
    let site = IVec2::new(30, 0);
    let (me, _) = worker_beside(&mut app, site + IVec2::new(-3, 0));
    let ids = post_dirt_digs(&mut app, site, 1, 1);
    run(&mut app, 0.2);
    let jobs = app.world.resource::<PerPlayer<Jobs>>();
    let holder = jobs[PlayerId(0)].board.get(ids[0]).and_then(|j| j.claimed_by);
    assert_eq!(holder, Some(me), "the worker standing beside the block took it, not one from the keep");
}

#[test]
fn a_second_job_beside_a_busy_worker_waits_for_them_instead_of_pulling_in_a_far_worker() {
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    run(&mut app, 1.0);
    let site = IVec2::new(30, 0);
    let (me, others) = worker_beside(&mut app, site + IVec2::new(-3, 0));
    // Two blocks side by side: one worker can do both in a couple of seconds.
    let ids = post_dirt_digs(&mut app, site, 2, 1);
    run(&mut app, 3.0);
    let jobs = app.world.resource::<vs_game::players::PerPlayer<vs_game::workers::Jobs>>();
    assert!(ids.iter().all(|id| jobs[vs_game::players::PlayerId(0)].board.get(*id).is_none()), "both blocks dug");
    let mut q = app.world.query::<(&vs_core::NetId, &vs_physics::CharacterBody)>();
    let moved: Vec<f32> = q.iter(&app.world).filter(|(id, _)| id.0 as u64 != me).map(|(_, b)| b.position.x).collect();
    let start: Vec<f32> = others.iter().map(|p| p.x).collect();
    let furthest = moved.iter().zip(&start).map(|(now, then)| (now - then).abs()).fold(0.0f32, f32::max);
    assert!(furthest < 6.0, "nobody else set off across the map for the second block (one moved {furthest:.1} blocks)");
}

#[test]
fn dynamite_is_made_by_workers_blows_a_crater_hurts_the_keep_beside_it_and_waits_to_be_set_off() {
    use vs_game::dynamite::{Charge, FUSE_SECS};
    use vs_game::resources::{IRON, WOOD};
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    run(&mut app, 0.5);
    let charges = |app: &mut App| app.world.query::<&Charge>().iter(&app.world).count();
    let armed = |app: &mut App| app.world.query::<&Charge>().iter(&app.world).filter(|c| c.armed).count();
    let arm_all = |app: &mut App| {
        for _ in 0..120 {
            if armed(app) == charges(app) {
                return;
            }
            run(app, 1.0);
        }
        panic!("workers never brought the charges' goods");
    };
    // Nothing to pay with: no charge.
    let spot = IVec2::new(14, 6);
    let ground = app.world.resource::<Navigation>().surface_at(spot).unwrap();
    let iron = p0::<vs_game::resources::Stockpile>(&app.world).0.get(IRON);
    if iron < 2 {
        send(&mut app, PlayerCommand::PlaceCharge { at: ground });
        run(&mut app, 0.1);
        assert_eq!(charges(&mut app), 0, "can't afford it");
    }
    vs_game::storage::add_to_keep(&mut app.world, IRON, 20);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 40);
    let wood = p0::<vs_game::resources::Stockpile>(&app.world).0.get(WOOD);
    // Not in mid-air, but on the ground.
    send(&mut app, PlayerCommand::PlaceCharge { at: ground + IVec3::Y * 4 });
    send(&mut app, PlayerCommand::PlaceCharge { at: ground });
    run(&mut app, 0.1);
    assert_eq!(charges(&mut app), 1, "one charge, on the ground");
    assert_eq!(p0::<vs_game::resources::Stockpile>(&app.world).0.get(WOOD), wood - 4, "its goods set aside");
    assert_eq!(armed(&mut app), 0, "workers have to bring them first");
    // Setting it off before then does nothing.
    send(&mut app, PlayerCommand::Detonate);
    run(&mut app, FUSE_SECS + 0.5);
    assert_eq!(charges(&mut app), 1, "an unarmed charge doesn't go off");
    arm_all(&mut app);
    // It saves and loads, still waiting.
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(charges(&mut loaded), 1, "the charge was saved");
    run(&mut app, 5.0);
    assert_eq!(charges(&mut app), 1, "nothing happens until it's set off");
    // A charge against the keep's wall too.
    let k = p0::<vs_game::keep::Keep>(&app.world).clone();
    let by_keep = IVec3::new(k.base.x + k.half + 1, k.base.y + 1, k.base.z);
    send(&mut app, PlayerCommand::PlaceCharge { at: by_keep });
    run(&mut app, 0.1);
    assert_eq!(charges(&mut app), 2);
    arm_all(&mut app);
    send(&mut app, PlayerCommand::Detonate);
    run(&mut app, FUSE_SECS + 0.5);
    assert_eq!(charges(&mut app), 0, "both went off");
    let nav = app.world.resource::<Navigation>();
    let after = nav.surface_at(spot).unwrap();
    assert!(after.y <= ground.y - 2, "a crater: ground at {} now {}", ground.y, after.y);
    let k2 = p0::<vs_game::keep::Keep>(&app.world).clone();
    assert!(k2.hp < k.hp, "the keep was hurt ({} -> {})", k.hp, k2.hp);
    let keep_block = app.world.resource::<vs_game::world::Blocks>().keep;
    assert_eq!(app.world.resource::<vs_voxel::VoxelWorld>().get(IVec3::new(k.base.x + k.half, k.base.y + 1, k.base.z)), keep_block, "but its walls stand");
}

#[test]
fn soldiers_ordered_far_away_get_there_leg_by_leg() {
    use vs_game::resources::{FOOD, IRON};
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    vs_game::storage::add_to_keep(&mut app.world, IRON, 40);
    vs_game::storage::add_to_keep(&mut app.world, FOOD, 200);
    for _ in 0..4 {
        send(&mut app, PlayerCommand::RecruitSoldier);
    }
    run(&mut app, 3.0);
    let soldiers: Vec<vs_core::NetId> = app.world.query_filtered::<&vs_core::NetId, bevy_ecs::query::With<vs_game::military::Soldier>>().iter(&app.world).copied().collect();
    assert_eq!(soldiers.len(), 4, "recruited");
    // A dry spot far from the keep (whatever lies between).
    let to = {
        let nav = app.world.resource::<Navigation>();
        let dry = |c: IVec2| (-3..=3).all(|dz| (-3..=3).all(|dx| nav.surface_at(c + IVec2::new(dx, dz)).is_some() && !nav.is_water(c + IVec2::new(dx, dz))));
        (0..60).flat_map(|k| [IVec2::new(-260, k * 8 - 240), IVec2::new(-260 + k * 4, -200)]).find(|c| dry(*c)).expect("dry land out there")
    };
    send(&mut app, PlayerCommand::MoveUnits { units: soldiers, to });
    run(&mut app, 240.0);
    let mut q = app.world.query_filtered::<&vs_physics::CharacterBody, bevy_ecs::query::With<vs_game::military::Soldier>>();
    for b in q.iter(&app.world) {
        let d = vs_core::glam::Vec2::new(b.position.x - to.x as f32, b.position.z - to.y as f32).length();
        assert!(d < 12.0, "a soldier at {} is {d:.0} from {to}", b.position);
    }
}

/// The enemies' flow field is repaired as blocks are dug and built, not worked out again: after
/// each batch of edits (walls near the keep, pits and mines further out) it is exactly the field
/// worked out from scratch; edits that change too much are worked out again in the background,
/// and the result is exact as well.
#[test]
fn the_enemy_field_stays_exact_as_the_world_is_edited() {
    let config = vs_game::maps::GameConfig {
        world: vs_game::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() },
        ..Default::default()
    };
    field_stays_exact(vs_game::build_app_with(&config), IVec2::ZERO);
}

/// In a match the enemies' field covers only round the keeps, out past where waves appear (not
/// the far corners of the map), and stays exact there as the world is edited.
#[test]
fn a_match_enemy_field_covers_round_the_keeps_and_stays_exact() {
    use vs_game::players::{PerPlayer, PlayerId};
    let config = vs_game::maps::GameConfig {
        players: 2,
        world: vs_game::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, extra_rivers: 1, ..Default::default() },
        ..Default::default()
    };
    let app = vs_game::build_app_with(&config);
    let keeps = app.world.resource::<PerPlayer<Keep>>().clone();
    let bounds = *app.world.resource::<vs_game::world::WorldBounds>();
    let nav = app.world.resource::<Navigation>();
    for p in [PlayerId(0), PlayerId(1)] {
        for s in vs_game::enemy::spawn_points(&bounds, &keeps, p) {
            assert!(nav.enemy_field_covers(s.floor().as_ivec2()), "player {p:?}'s spawn point {s}");
        }
    }
    // The corner of the map farthest from both keeps.
    let (min, max) = (bounds.min_block(), bounds.max_block());
    let corners = [IVec2::new(min.x, min.z), IVec2::new(max.x - 1, min.z), IVec2::new(min.x, max.z - 1), IVec2::new(max.x - 1, max.z - 1)];
    let far = |c: &IVec2| keeps.0.iter().map(|k| (IVec2::new(k.base.x, k.base.z) - *c).as_vec2().length()).fold(f32::MAX, f32::min);
    let corner = corners.into_iter().max_by(|a, b| far(a).total_cmp(&far(b))).unwrap();
    assert!(!nav.enemy_field_covers(corner), "not the far corner {corner}");
    let centre = IVec2::new(keeps[PlayerId(0)].base.x, keeps[PlayerId(0)].base.z);
    field_stays_exact(app, centre);
}

/// Edits round `centre` (walls near it, pits and mines further out): after each batch the
/// enemies' field is exactly the one worked out from scratch.
fn field_stays_exact(mut app: App, centre: IVec2) {
    run(&mut app, 0.2);
    app.world.resource_mut::<Navigation>().ensure_field();
    app.world.resource::<Navigation>().check_enemy_field().unwrap_or_else(|e| panic!("before any edit: {e}"));
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut rand = move |n: i32| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng % n as u64) as i32
    };
    let stone = app.world.resource::<vs_game::world::Blocks>().stone;
    for round in 0..60 {
        // A few edits: near the keep (a third of the time) or out where workers mine.
        let near = round % 3 == 0;
        let edits: Vec<(IVec3, bool)> = (0..1 + rand(6))
            .map(|_| {
                let spread = if near { 16 } else { 120 };
                let c = centre + IVec2::new(rand(2 * spread) - spread, rand(2 * spread) - spread);
                let y = app.world.resource::<Navigation>().surface_at(c).map_or(20, |s| s.y);
                if rand(3) == 0 { (IVec3::new(c.x, y - 1, c.y), false) } else { (IVec3::new(c.x, y + rand(2), c.y), true) }
            })
            .collect();
        {
            let mut vw = app.world.resource_mut::<vs_voxel::VoxelWorld>();
            for (p, solid) in edits {
                vw.set(p, if solid { stone } else { vs_voxel::BlockId::AIR });
            }
        }
        app.run_tick();
        // (A change too big to repair is worked out again over the next ticks, on the live
        // graph: keep editing for a while as it runs, then let it settle.)
        let mut waited = 0;
        while app.world.resource::<Navigation>().check_enemy_field() == Err("being worked out again".into()) && waited < 4000 {
            if waited < 40 && waited % 4 == 0 {
                let c = centre + IVec2::new(rand(240) - 120, rand(240) - 120);
                let y = app.world.resource::<Navigation>().surface_at(c).map_or(20, |s| s.y);
                let (p, solid) = if rand(2) == 0 { (IVec3::new(c.x, y - 1, c.y), false) } else { (IVec3::new(c.x, y, c.y), true) };
                app.world.resource_mut::<vs_voxel::VoxelWorld>().set(p, if solid { stone } else { vs_voxel::BlockId::AIR });
            }
            app.run_tick();
            waited += 1;
        }
        let nodes = app.world.resource::<Navigation>().check_enemy_field().unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert!(nodes > 1000);
    }
    let (repairs, rebuilds) = app.world.resource::<Navigation>().enemy_field_stats();
    println!("{repairs} repairs, {rebuilds} rebuilds");
    assert!(repairs >= 30, "mostly repaired, not worked out again: {repairs} repairs, {rebuilds} rebuilds");
}

/// X-ray: V turns it on (cutting just below the ground under the cursor), [ and ] move the cut,
/// V again turns it off; while on, the renderer is told what to cut away.
#[test]
fn x_ray_toggles_and_moves_its_cut() {
    use vs_core::input::{Input, Key};
    let mut app = vs_game::build_app();
    run_with_frames(&mut app, 0.2);
    let press = |app: &mut App, k: Key| {
        app.world.resource_mut::<Input>().tap_key(k);
        run_with_frames(app, 1.0 / 60.0);
    };
    press(&mut app, Key::Char('V'));
    let on = app.world.resource::<vs_game::controls::Controls>().xray.expect("x-ray on");
    assert!(app.world.resource::<vs_render::RenderQueue>().cutaway.is_some(), "something to cut");
    press(&mut app, Key::Char('['));
    press(&mut app, Key::Char('['));
    press(&mut app, Key::Char(']'));
    assert_eq!(app.world.resource::<vs_game::controls::Controls>().xray, Some(on - 1));
    press(&mut app, Key::Char('V'));
    assert_eq!(app.world.resource::<vs_game::controls::Controls>().xray, None);
    assert!(app.world.resource::<vs_render::RenderQueue>().cutaway.is_none());
}

/// Workers sent to the same spot don't end up standing on top of each other there.
#[test]
fn workers_sent_to_one_spot_spread_out() {
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    let keep = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[vs_game::players::PlayerId(0)].center();
    for i in 0..4 {
        vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), keep + Vec3::new(i as f32, 0.0, 8.0));
    }
    let ids: Vec<vs_core::NetId> = app.world.query_filtered::<&vs_core::NetId, With<vs_game::workers::Worker>>().iter(&app.world).copied().collect();
    let to = IVec2::new(keep.x as i32 + 12, keep.z as i32 + 4);
    // One order each, all to the very same column.
    for &id in &ids {
        send(&mut app, PlayerCommand::MoveUnits { units: vec![id], to });
    }
    run(&mut app, 15.0);
    let mut q = app.world.query_filtered::<&vs_physics::CharacterBody, With<vs_game::workers::Worker>>();
    let feet: Vec<Vec3> = q.iter(&app.world).map(|b| b.position).collect();
    let mut closest = f32::MAX;
    for (i, a) in feet.iter().enumerate() {
        for b in &feet[i + 1..] {
            closest = closest.min(vs_core::glam::Vec2::new(a.x - b.x, a.z - b.z).length());
        }
    }
    assert!(feet.len() >= 8, "{} workers", feet.len());
    assert!(closest >= 0.5, "two workers stand {closest:.2} apart");
}

#[test]
fn a_doorway_clicked_in_a_gap_fills_it_as_a_gate_with_posts_to_its_lintel() {
    use vs_game::actions::{Action, LineKind, plan};
    use vs_game::players::PlayerId;
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    // Like a bridge's deck: a level strip three wide between parapets one block high.
    let base = p0::<vs_game::keep::Keep>(&app.world).base;
    let g = base.y - 1;
    let (stone, wall) = {
        let b = app.world.resource::<vs_game::world::Blocks>();
        (b.stone, b.wall)
    };
    {
        let mut w = app.world.resource_mut::<VoxelWorld>();
        for z in -3..=3i32 {
            for x in 9..=15 {
                for y in g - 2..=g + 6 {
                    let b = if y <= g { stone } else if y == g + 1 && z.abs() == 2 { wall } else { vs_voxel::BlockId::AIR };
                    w.set(IVec3::new(base.x + x, y, base.z + z), b);
                }
            }
        }
    }
    run(&mut app, 0.5);
    let at = [base.x + 12, base.z];
    let cells = plan(&mut app.world, PlayerId(0), &Action::BuildLine { kind: LineKind::Door, from: at, to: at, height: None, material: None }).cells;
    let has = |x: i32, y: i32, z: i32| cells.contains(&[base.x + x, y, base.z + z]);
    // Doors across all three columns, with the lintel over them …
    for z in -1..=1 {
        assert!(has(12, g + 1, z) && has(12, g + 2, z) && has(12, g + 3, z), "door and lintel at z {z}: {cells:?}");
    }
    // … and the parapets raised beside it to the lintel.
    for z in [-2, 2] {
        assert!(has(12, g + 2, z) && has(12, g + 3, z), "post at z {z}: {cells:?}");
    }
    assert_eq!(cells.len(), 13, "nothing else: {cells:?}");
}
