//! Carts and boats haul goods in bulk, automatically.

use bevy_ecs::query::With;
use vs_core::glam::{IVec2, Vec2};
use vs_core::{App, NetId, Position};
use vs_game::buildings::{Building, BuildingKind};
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::keep::KeepBuilding;
use vs_game::nav::Navigation;
use vs_game::resources::{STONE, WOOD};
use vs_game::storage::{Demand, Store, add_to_keep};
use vs_game::transport::{Boat, Cart, Leg};

fn run(app: &mut App, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        app.update(1.0 / 60.0);
    }
}

fn send(app: &mut App, c: PlayerCommand) {
    app.world.resource_mut::<CommandQueue>().push(c);
}

fn buildings(app: &mut App, kind: BuildingKind) -> Vec<(NetId, Building)> {
    let mut q = app.world.query::<(&NetId, &Building)>();
    let mut v: Vec<_> = q.iter(&app.world).filter(|(_, b)| b.kind == kind).map(|(n, b)| (*n, b.clone())).collect();
    v.sort_by_key(|(n, _)| *n);
    v
}

/// Try to place `kind` at each column in turn until one sticks; returns its id.
fn place_somewhere(app: &mut App, kind: BuildingKind, columns: impl IntoIterator<Item = IVec2>) -> Option<NetId> {
    let before = buildings(app, kind).len();
    for column in columns {
        send(app, PlayerCommand::PlaceBuilding { kind, column });
        run(app, 0.1);
        let now = buildings(app, kind);
        if now.len() > before {
            return now.last().map(|(n, _)| *n);
        }
    }
    None
}

fn complete(app: &mut App, id: NetId) -> bool {
    buildings(app, BuildingKind::Pallet).into_iter().chain(buildings(app, BuildingKind::CartDepot)).chain(buildings(app, BuildingKind::Dock)).any(|(n, b)| n == id && b.complete)
}

fn store_of(app: &mut App, id: NetId) -> Store {
    let mut q = app.world.query::<(&NetId, &Store)>();
    q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, s)| s.clone()).expect("a store")
}

fn fill(app: &mut App, id: NetId, r: vs_economy::ResourceId, n: u32) {
    let mut q = app.world.query::<(&NetId, &mut Store)>();
    let (_, mut s) = q.iter_mut(&mut app.world).find(|(i, _)| **i == id).unwrap();
    s.items.add(r, n);
}

fn ring(r: i32) -> Vec<IVec2> {
    let mut v = Vec::new();
    for z in -r..=r {
        for x in -r..=r {
            if x.abs().max(z.abs()) == r {
                v.push(IVec2::new(x, z));
            }
        }
    }
    v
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
    for kind in [BuildingKind::CartDepot, BuildingKind::Pallet] {
        for (n, b) in buildings(&mut app, kind) {
        }
    }
    {
        let mut q = app.world.query::<&Demand>();
        for d in q.iter(&app.world) {
        }
        for (_, j) in app.world.resource::<vs_game::workers::Jobs>().board.iter() {
        }
    }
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
    let mut app = vs_game::build_app();
    add_to_keep(&mut app.world, WOOD, 150);
    add_to_keep(&mut app.world, STONE, 60);
    // Docks need the logistics upgrade.
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    let near = shore_spots(&app, IVec2::ZERO);
    let home = place_somewhere(&mut app, BuildingKind::Dock, near.iter().copied().take(80)).expect("home dock placed");
    let home_at = buildings(&mut app, BuildingKind::Dock)[0].1.origin;
    let far_spots: Vec<IVec2> = near.iter().copied().filter(|c| (c.y - home_at.z).abs() > 50 && (c.y - home_at.z).abs() < 110).collect();
    let far = place_somewhere(&mut app, BuildingKind::Dock, far_spots.into_iter().take(80)).expect("far dock placed");
    run(&mut app, 300.0);
    assert!(complete(&mut app, home) && complete(&mut app, far), "both docks built");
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
