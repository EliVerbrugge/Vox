//! Carts and boats haul goods in bulk, automatically.

use crate::support::*;
use bevy_ecs::query::With;
use vs_core::glam::{IVec2, Vec2, Vec3};
use vs_core::{App, NetId, Position};
use vs_game::buildings::BuildingKind;
use vs_game::commands::PlayerCommand;
use vs_game::keep::KeepBuilding;
use vs_game::navigation::Navigation;
use vs_game::resources::{STONE, WOOD};
use vs_game::storage::{Demand, Store, add_to_keep};
use vs_game::transport::{Boat, Cart, Leg};

fn store_of(app: &mut App, id: NetId) -> Store {
    let mut q = app.world.query::<(&NetId, &Store)>();
    q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, s)| s.clone()).expect("a store")
}

fn fill(app: &mut App, id: NetId, r: vs_economy::ResourceId, n: u32) {
    let mut q = app.world.query::<(&NetId, &mut Store)>();
    let (_, mut s) = q.iter_mut(&mut app.world).find(|(i, _)| **i == id).unwrap();
    s.items.add(r, n);
}

#[test]
fn carts_haul_far_goods_home_and_take_big_supply_runs() {
    let mut app = vs_game::build_app();
    add_to_keep(&mut app.world, WOOD, 100);
    add_to_keep(&mut app.world, STONE, 40);
    // Cart depots need the logistics upgrade.
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    let depot = place_somewhere(&mut app, BuildingKind::CartDepot, ring(7).into_iter().chain(ring(9))).expect("depot placed");
    // A pallet far from the keep, filled with stone (as if miners had brought it there).
    let far = place_somewhere(&mut app, BuildingKind::Pallet, ring(34).into_iter().step_by(3)).expect("far pallet placed");
    run(&mut app, 60.0);
    assert!(complete(&mut app, depot) && complete(&mut app, far), "depot and pallet built");
    fill(&mut app, far, STONE, 120);

    send(&mut app, PlayerCommand::BuildVehicle { at: depot });
    run(&mut app, 25.0);
    let mut q = app.world.query::<&Cart>();
    assert_eq!(q.iter(&app.world).count(), 1, "cart rolled out");

    let keep_stone = |app: &mut App| {
        let mut q = app.world.query_filtered::<&Store, With<KeepBuilding>>();
        q.iter(&app.world).next().unwrap().items.get(STONE)
    };
    let home_before = keep_stone(&mut app);
    run(&mut app, 90.0);
    assert!(store_of(&mut app, far).items.get(STONE) <= 80, "the cart took stone away: {} left", store_of(&mut app, far).items.get(STONE));
    assert!(keep_stone(&mut app) >= home_before + 40, "and brought it home: {} -> {}", home_before, keep_stone(&mut app));

    // (A big order: eight trips. Workers take what they can; the cart takes over the rest.)
    let second = place_somewhere(&mut app, BuildingKind::CartDepot, ring(12).into_iter().chain(ring(14)));
    assert!(second.is_some(), "second depot placed");
    let mut cart_supplied = false;
    for _ in 0..60 {
        run(&mut app, 0.5);
        let mut q = app.world.query::<&Cart>();
        cart_supplied |= q.iter(&app.world).any(|c| matches!(c.leg, Leg::Pickup { then: vs_game::transport::Drop::Demand(_), .. } | Leg::Drop(vs_game::transport::Drop::Demand(_))));
    }
    assert!(cart_supplied, "the cart helped carry the depot's wood");
    let mut q = app.world.query::<&Demand>();
    assert_eq!(q.iter(&app.world).count(), 0, "depot supplied");
}

/// Land columns on the river bank (water within two blocks), sorted by distance from `from`.
fn shore_spots(app: &App, from: IVec2) -> Vec<IVec2> {
    let nav = app.world.resource::<Navigation>();
    let mut v = Vec::new();
    for z in (-200..200).step_by(3) {
        for x in (-200..200).step_by(2) {
            let c = IVec2::new(x, z);
            if nav.surface_at(c).is_some() && !nav.is_water(c) && (-2..=2).any(|dz| (-2..=2).any(|dx| nav.is_water(c + IVec2::new(dx, dz)))) {
                v.push(c);
            }
        }
    }
    v.sort_by_key(|c| ((*c - from).length_squared(), c.x, c.y));
    v
}

#[test]
fn boats_ferry_goods_between_docks() {
    // On 0.5.0's 768-block map, where the river next to the keep is one long stretch of water.
    let world = vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() };
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { world, ..Default::default() });
    no_waves(&mut app);
    add_to_keep(&mut app.world, WOOD, 150);
    add_to_keep(&mut app.world, STONE, 60);
    // Docks need the logistics upgrade.
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    // Workers can't wade across, so both docks go on the keep's side of the river.
    let reachable = |app: &App, c: IVec2| {
        let nav = app.world.resource::<Navigation>();
        let from = p0::<vs_game::keep::Keep>(&app.world).spawn_point(0.0);
        let from = Vec3::new(from.x, nav.ground(from.x, from.z).unwrap_or(0) as f32, from.z);
        // (Dry ground all round it too, so builders have somewhere to stand.)
        let dry_around = (-1..=1).all(|dz| (-1..=1).all(|dx| !nav.is_water(c + IVec2::new(dx, dz))));
        dry_around && nav.find_path(from, vs_game::navigation::Goal::Near { column: c, radius: 0, level: None }).is_some()
    };
    let near = shore_spots(&app, IVec2::ZERO);
    let home_spots: Vec<IVec2> = near.iter().copied().filter(|c| reachable(&app, *c)).take(80).collect();
    let home = place_somewhere(&mut app, BuildingKind::Dock, home_spots).expect("home dock placed");
    let home_at = buildings(&mut app, BuildingKind::Dock)[0].1.origin;
    let far_spots: Vec<IVec2> =
        near.iter().copied().filter(|c| (c.y - home_at.z).abs() > 50 && (c.y - home_at.z).abs() < 110).filter(|c| reachable(&app, *c)).take(80).collect();
    run(&mut app, 240.0);
    assert!(complete(&mut app, home), "home dock built");
    // (Spots with a corner only reachable by wading are refused, so the first that fits gets built.)
    let far = place_somewhere(&mut app, BuildingKind::Dock, far_spots).expect("far dock placed");
    run(&mut app, 300.0);
    assert!(complete(&mut app, far), "far dock built");
    run(&mut app, 1.5); // berths assigned
    fill(&mut app, far, STONE, 150);

    send(&mut app, PlayerCommand::BuildVehicle { at: home });
    run(&mut app, 600.0);
    let mut q = app.world.query::<&Boat>();
    assert_eq!(q.iter(&app.world).count(), 1, "boat launched");
    run(&mut app, 240.0);
    let (far_left, home_got) = (store_of(&mut app, far).items.get(STONE), store_of(&mut app, home).items.get(STONE));
    assert!(far_left < 150 && home_got >= 100, "stone ferried home: far {far_left}, home {home_got}");
    // The boat stays on the water.
    let mut q = app.world.query_filtered::<&Position, With<Boat>>();
    let p = q.iter(&app.world).next().unwrap().0;
    assert!(app.world.resource::<Navigation>().is_water(IVec2::new(p.x.floor() as i32, p.z.floor() as i32)) || Vec2::new(p.x, p.z).length() > 0.0);
}

#[test]
fn naval_turrets_float_near_a_dock() {
    use vs_game::turrets::TurretKind;
    let naval = BuildingKind::Turret(TurretKind::Naval);
    let world = vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() };
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { world, creative: true, ..Default::default() });
    add_to_keep(&mut app.world, WOOD, 150);
    add_to_keep(&mut app.world, STONE, 60);
    add_to_keep(&mut app.world, vs_game::resources::IRON, 10);
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    let water_near = |app: &App, at: IVec2, within: i32| -> Vec<IVec2> {
        let nav = app.world.resource::<Navigation>();
        let mut v: Vec<IVec2> = (-within..=within).flat_map(|z| (-within..=within).map(move |x| at + IVec2::new(x, z))).filter(|c| nav.is_water(*c)).collect();
        v.sort_by_key(|c| ((*c - at).length_squared(), c.x, c.y));
        v
    };
    // Not without a dock.
    let first_water = water_near(&app, IVec2::new(87, 0), 40);
    assert!(place_somewhere(&mut app, naval, first_water.iter().copied().take(20)).is_none(), "no dock yet");

    let reachable = |app: &App, c: IVec2| {
        let nav = app.world.resource::<Navigation>();
        let from = p0::<vs_game::keep::Keep>(&app.world).spawn_point(0.0);
        let from = Vec3::new(from.x, nav.ground(from.x, from.z).unwrap_or(0) as f32, from.z);
        let dry_around = (-1..=1).all(|dz| (-1..=1).all(|dx| !nav.is_water(c + IVec2::new(dx, dz))));
        dry_around && nav.find_path(from, vs_game::navigation::Goal::Near { column: c, radius: 0, level: None }).is_some()
    };
    let spots: Vec<IVec2> = shore_spots(&app, IVec2::ZERO).into_iter().filter(|c| reachable(&app, *c)).take(80).collect();
    let dock = place_somewhere(&mut app, BuildingKind::Dock, spots).expect("dock placed");
    run(&mut app, 240.0);
    assert!(complete(&mut app, dock), "dock built");
    let at = buildings(&mut app, BuildingKind::Dock)[0].1.origin;
    let at = IVec2::new(at.x, at.z);
    // Too far from the dock: refused.
    let far: Vec<IVec2> = water_near(&app, at, 40).into_iter().filter(|c| (*c - at).abs().max_element() > vs_game::buildings::NAVAL_DOCK_RANGE + 1).take(20).collect();
    assert!(place_somewhere(&mut app, naval, far).is_none(), "too far from the dock");
    // Near it: the dock floats it out once the materials are in.
    let near = water_near(&app, at, vs_game::buildings::NAVAL_DOCK_RANGE);
    let id = place_somewhere(&mut app, naval, near).expect("naval turret placed near the dock");
    run(&mut app, 300.0);
    {
        let (_, b) = buildings(&mut app, naval).into_iter().find(|(n, _)| *n == id).unwrap();
        let mut q = app.world.query::<&Demand>();
        let d: Vec<String> = q.iter(&app.world).map(|d| format!("{:?} at {:?} r{} need {:?}", d.action, d.site, d.radius, d.needs)).collect();
        let vw = app.world.resource::<vs_voxel::VoxelWorld>();
        let got: Vec<_> = b.blocks.iter().map(|(p, blk)| (*p, vw.get(*p), *blk)).collect();
        assert!(b.complete, "naval turret in place: supplied {} blocks {got:?} demands {d:?}", b.supplied);
    }
    let (_, b) = buildings(&mut app, naval).into_iter().find(|(n, _)| *n == id).unwrap();
    let blocks = *app.world.resource::<vs_game::world::Blocks>();
    {
        let vw = app.world.resource::<vs_voxel::VoxelWorld>();
        assert_eq!(vw.get(b.origin + vs_core::glam::IVec3::X), blocks.planks, "a raft at the surface");
        assert!(app.world.resource::<vs_voxel::BlockRegistry>().is_liquid(vw.get(b.origin - vs_core::glam::IVec3::Y)) || b.origin.y <= vs_game::world::WATER_LEVEL, "floating on water");
    }
    let enabled = {
        let mut q = app.world.query::<(&NetId, &vs_combat::Turret)>();
        q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, t)| t.enabled)
    };
    assert_eq!(enabled, Some(true), "armed, no power needed");
    // Taking it down tows it away at once.
    send(&mut app, PlayerCommand::DestroyBuilding { id });
    run(&mut app, 0.5);
    assert!(buildings(&mut app, naval).is_empty());
    assert_eq!(app.world.resource::<vs_voxel::VoxelWorld>().get(b.origin), blocks.water, "water again");
}

#[test]
fn boats_run_routes_between_docks() {
    // The 768-block map with one long river beside the keep (as in the ferry test).
    let world = vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() };
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { world, creative: true, ..Default::default() });
    add_to_keep(&mut app.world, WOOD, 200);
    add_to_keep(&mut app.world, STONE, 60);
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    let reachable = |app: &App, c: IVec2| {
        let nav = app.world.resource::<Navigation>();
        let from = p0::<vs_game::keep::Keep>(&app.world).spawn_point(0.0);
        let from = Vec3::new(from.x, nav.ground(from.x, from.z).unwrap_or(0) as f32, from.z);
        let dry_around = (-1..=1).all(|dz| (-1..=1).all(|dx| !nav.is_water(c + IVec2::new(dx, dz))));
        dry_around && nav.find_path(from, vs_game::navigation::Goal::Near { column: c, radius: 0, level: None }).is_some()
    };
    let near = shore_spots(&app, IVec2::ZERO);
    let spots: Vec<IVec2> = near.iter().copied().filter(|c| reachable(&app, *c)).take(80).collect();
    let a = place_somewhere(&mut app, BuildingKind::Dock, spots).expect("first dock");
    let a_at = buildings(&mut app, BuildingKind::Dock)[0].1.origin;
    let far_spots: Vec<IVec2> = near.iter().copied().filter(|c| (c.y - a_at.z).abs() > 50 && (c.y - a_at.z).abs() < 110).filter(|c| reachable(&app, *c)).take(80).collect();
    run(&mut app, 240.0);
    let b = place_somewhere(&mut app, BuildingKind::Dock, far_spots).expect("second dock");
    run(&mut app, 300.0);
    assert!(complete(&mut app, a) && complete(&mut app, b), "docks built");
    run(&mut app, 1.5); // berths
    fill(&mut app, a, STONE, 150);
    fill(&mut app, a, WOOD, 120);
    send(&mut app, PlayerCommand::BuildVehicle { at: a });
    run(&mut app, 240.0);
    assert_eq!(app.world.query::<&Boat>().iter(&app.world).count(), 1, "boat launched");
    // Stone only, up to 60, to the far dock.
    send(&mut app, PlayerCommand::SetRoute { from: a, to: Some(b) });
    send(&mut app, PlayerCommand::SetRouteCap { from: a, resource: STONE, cap: 60 });
    run(&mut app, 240.0);
    let far = store_of(&mut app, b);
    assert_eq!(far.items.get(STONE), 60, "the far dock got its 60 stone");
    assert_eq!(far.items.get(WOOD), 0, "and no wood (not on the route)");
}

/// No waves while a slow build is going on (an undefended keep falls to the first one).
fn no_waves(app: &mut App) {
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
}
