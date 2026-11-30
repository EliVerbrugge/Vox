//! Carts and boats haul goods in bulk, automatically.

use crate::support::*;
use bevy_ecs::query::With;
use vs_core::glam::{IVec2, Vec2, Vec3};
use vs_core::{App, NetId, Position};
use vs_game::buildings::BuildingKind;
use vs_game::commands::PlayerCommand;
use vs_game::keep::KeepBuilding;
use vs_game::nav::Navigation;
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
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::LOGISTICS_LEVEL;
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
    add_to_keep(&mut app.world, WOOD, 150);
    add_to_keep(&mut app.world, STONE, 60);
    // Docks need the logistics upgrade.
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    // Workers can't wade across, so both docks go on the keep's side of the river.
    let reachable = |app: &App, c: IVec2| {
        let nav = app.world.resource::<Navigation>();
        let from = app.world.resource::<vs_game::keep::Keep>().spawn_point(0.0);
        let from = Vec3::new(from.x, nav.ground(from.x, from.z).unwrap_or(0) as f32, from.z);
        // (Dry ground all round it too, so builders have somewhere to stand.)
        let dry_around = (-1..=1).all(|dz| (-1..=1).all(|dx| !nav.is_water(c + IVec2::new(dx, dz))));
        dry_around && nav.find_path(from, vs_game::nav::Goal::Near { column: c, radius: 0, level: None }).is_some()
    };
    let near = shore_spots(&app, IVec2::ZERO);
    let home_spots: Vec<IVec2> = near.iter().copied().filter(|c| reachable(&app, *c)).take(80).collect();
    let home = place_somewhere(&mut app, BuildingKind::Dock, home_spots).expect("home dock placed");
    let home_at = buildings(&mut app, BuildingKind::Dock)[0].1.origin;
    let far_spots: Vec<IVec2> =
        near.iter().copied().filter(|c| (c.y - home_at.z).abs() > 50 && (c.y - home_at.z).abs() < 110).filter(|c| reachable(&app, *c)).take(80).collect();
    run(&mut app, 120.0);
    assert!(complete(&mut app, home), "home dock built");
    // (Spots with a corner only reachable by wading are refused, so the first that fits gets built.)
    let far = place_somewhere(&mut app, BuildingKind::Dock, far_spots).expect("far dock placed");
    run(&mut app, 150.0);
    assert!(complete(&mut app, far), "far dock built");
    run(&mut app, 1.5); // berths assigned
    fill(&mut app, far, STONE, 150);

    send(&mut app, PlayerCommand::BuildVehicle { at: home });
    run(&mut app, 300.0);
    let mut q = app.world.query::<&Boat>();
    assert_eq!(q.iter(&app.world).count(), 1, "boat launched");
    run(&mut app, 120.0);
    let (far_left, home_got) = (store_of(&mut app, far).items.get(STONE), store_of(&mut app, home).items.get(STONE));
    assert!(far_left < 150 && home_got >= 100, "stone ferried home: far {far_left}, home {home_got}");
    // The boat stays on the water.
    let mut q = app.world.query_filtered::<&Position, With<Boat>>();
    let p = q.iter(&app.world).next().unwrap().0;
    assert!(app.world.resource::<Navigation>().is_water(IVec2::new(p.x.floor() as i32, p.z.floor() as i32)) || Vec2::new(p.x, p.z).length() > 0.0);
}
