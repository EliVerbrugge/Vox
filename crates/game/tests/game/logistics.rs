//! Storage and logistics: goods live in stores (keep cellar, camps, pallets); spending sends
//! workers to fetch them.

use crate::support::*;
use bevy_ecs::query::With;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::buildings::{Building, BuildingKind};
use vs_game::commands::{DesignationKind, PlayerCommand};
use vs_game::keep::KeepBuilding;
use vs_game::resources::{FOOD, STONE, Stockpile, WOOD};
use vs_game::storage::{Demand, PALLET_CAPACITY, Store};
use vs_game::workers::Worker;

fn cellar(app: &mut App) -> Store {
    let mut q = app.world.query_filtered::<&Store, With<KeepBuilding>>();
    q.iter(&app.world).next().unwrap().clone()
}

fn pallets(app: &mut App) -> Vec<Store> {
    let mut q = app.world.query::<(&Store, &Building)>();
    q.iter(&app.world).filter(|(_, b)| b.kind == BuildingKind::Pallet).map(|(s, _)| s.clone()).collect()
}

fn count<T: bevy_ecs::component::Component>(app: &mut App) -> usize {
    let mut q = app.world.query_filtered::<(), With<T>>();
    q.iter(&app.world).count()
}

#[test]
fn starting_goods_are_in_the_keep_cellar() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.2);
    let c = cellar(&mut app);
    assert_eq!(c.items.get(WOOD), 40);
    assert_eq!(p0::<Stockpile>(&app.world).0.get(WOOD), 40, "the HUD total counts the cellar");
}

#[test]
fn pallets_take_one_resource_and_stack_up() {
    let mut p = Store::pallet();
    assert_eq!(p.put(WOOD, 150), 150);
    assert_eq!(p.space_for(STONE), 0, "one resource per pallet");
    assert_eq!(p.put(WOOD, 100), PALLET_CAPACITY - 150, "up to its capacity");
    p.take(WOOD, PALLET_CAPACITY);
    assert_eq!(p.space_for(STONE), PALLET_CAPACITY, "empty again: takes anything");
}

#[test]
fn gathered_wood_overflows_onto_pallets() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    for column in [IVec2::new(8, 8), IVec2::new(9, 8), IVec2::new(10, 8)] {
        send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Pallet, column });
    }
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(40, 40) });
    run(&mut app, 300.0);
    let c = cellar(&mut app);
    let on_pallets: u32 = pallets(&mut app).iter().map(|p| p.items.get(WOOD)).sum();
    assert!(pallets(&mut app).len() == 3, "pallets built");
    assert!(c.items.get(WOOD) >= 140, "cellar filled first (nearest): {}", c.items.get(WOOD));
    assert!(on_pallets > 0, "then the pallets: {on_pallets}");
    assert!(pallets(&mut app).iter().all(|p| p.items.get(STONE) == 0));
}

#[test]
fn materials_are_carried_to_blueprints() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let column = IVec2::new(-9, 8);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column });
    run(&mut app, 0.5);
    let farm = |app: &mut App| {
        let mut q = app.world.query::<&Building>();
        q.iter(&app.world).find(|b| b.kind == BuildingKind::Farm).cloned()
    };
    let b = farm(&mut app).expect("blueprint placed");
    assert!(!b.supplied, "waiting for its wood");
    assert_eq!(count::<Demand>(&mut app), 1);
    assert_eq!(p0::<Stockpile>(&app.world).0.get(WOOD), 20, "its 20 wood are claimed at once");
    run(&mut app, 60.0);
    let b = farm(&mut app).unwrap();
    assert!(b.supplied && b.complete, "wood arrived, farm built");
    assert_eq!(cellar(&mut app).items.get(WOOD), 20, "fetched from the cellar");
    assert_eq!(count::<Demand>(&mut app), 0);
}

#[test]
fn cancelling_returns_delivered_goods() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::House, column: IVec2::new(-9, 8) });
    // Cancel while the wood is still being carried over.
    run(&mut app, 1.0);
    let orders: Vec<u32> = p0::<vs_game::orders::Orders>(&app.world).list.iter().filter(|o| !o.permanent).map(|o| o.id).collect();
    assert_eq!(orders.len(), 1, "one order bringing materials");
    send(&mut app, PlayerCommand::CancelOrder { order: orders[0] });
    run(&mut app, 20.0);
    assert_eq!(count::<Demand>(&mut app), 0);
    assert_eq!(count::<Building>(&mut app), 0, "blueprint gone");
    assert_eq!(p0::<Stockpile>(&app.world).0.get(WOOD), 40, "every bit of wood is back in storage");
}

#[test]
fn training_uses_food_already_in_the_keep_at_once() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let before = count::<Worker>(&mut app);
    send(&mut app, PlayerCommand::TrainWorker);
    run(&mut app, 0.2);
    assert_eq!(count::<Worker>(&mut app), before + 1, "food was in the cellar: no carrying needed");
    assert_eq!(cellar(&mut app).items.get(FOOD), 20);
}

#[test]
fn spending_more_than_is_stored_does_nothing() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(-9, 8) });
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(8, 8) });
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(8, -9) });
    run(&mut app, 0.5);
    assert_eq!(count::<Building>(&mut app), 2, "40 wood pays for two farms, not three");
}

#[test]
fn rows_of_pallets_are_one_order() {
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 60);
    run(&mut app, 0.5);
    let columns: Vec<IVec2> = (5..=9).map(|x| IVec2::new(x, 6)).collect();
    send(&mut app, PlayerCommand::PlaceMany { kind: BuildingKind::Pallet, columns });
    run(&mut app, 0.5);
    let orders: Vec<String> = p0::<vs_game::orders::Orders>(&app.world).list.iter().filter(|o| !o.permanent).map(|o| o.label.clone()).collect();
    assert_eq!(orders, vec!["Pallet ×5".to_string()], "one entry in the job panel");
    run(&mut app, 60.0);
    assert_eq!(pallets(&mut app).len(), 5, "all five built");
    let mut q = app.world.query::<&Building>();
    assert!(q.iter(&app.world).all(|b| b.complete));
}

/// A queue of workers to train, the food out on a pallet: it's carried to the keep for the one
/// highest in the panel first (the newest goes on top), a recruit at a time, not a share each.
#[test]
fn food_for_a_queue_of_recruits_fills_the_top_one_first() {
    let mut app = vs_game::build_app();
    hold_off_waves_here(&mut app);
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Pallet, column: IVec2::new(14, 0) });
    for _ in 0..60 {
        run(&mut app, 1.0);
        if pallets(&mut app).len() == 1 {
            break;
        }
    }
    assert_eq!(pallets(&mut app).len(), 1, "pallet built");
    // All the food onto the pallet, none left in the keep.
    {
        let mut q = app.world.query::<(&mut Store, Option<&KeepBuilding>)>();
        let mut food = 0;
        for (mut s, keep) in q.iter_mut(&mut app.world) {
            if keep.is_some() {
                food += s.items.get(FOOD);
                s.take(FOOD, u32::MAX);
            }
        }
        for (mut s, keep) in q.iter_mut(&mut app.world) {
            if keep.is_none() {
                s.put(FOOD, food + 40);
            }
        }
    }
    for _ in 0..3 {
        send(&mut app, PlayerCommand::TrainWorker);
    }
    run(&mut app, 0.5);
    let partly = |app: &mut App| {
        let mut q = app.world.query::<&vs_game::storage::Demand>();
        q.iter(&app.world).filter(|d| d.needs.get(FOOD) > 0 && d.needs.get(FOOD) < d.total.get(FOOD)).count()
    };
    let workers0 = count::<vs_game::workers::Worker>(&mut app);
    for _ in 0..120 {
        run(&mut app, 0.5);
        assert!(partly(&mut app) <= 1, "one recruit filled at a time");
        if count::<vs_game::workers::Worker>(&mut app) == workers0 + 3 {
            return;
        }
    }
    panic!("all three trained");
}

fn hold_off_waves_here(app: &mut App) {
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
}

/// Everything a player has: in stores, in workers' hands, and delivered to demands so far.
fn all_goods(app: &mut App, r: vs_economy::ResourceId) -> u32 {
    let mut q = app.world.query::<&Store>();
    let stored: u32 = q.iter(&app.world).map(|s| s.items.get(r)).sum();
    let mut q = app.world.query::<&Worker>();
    let carried: u32 = q.iter(&app.world).filter_map(|w| w.carrying).filter(|c| c.0 == r).map(|c| c.1).sum();
    let mut q = app.world.query::<&Demand>();
    let delivered: u32 = q.iter(&app.world).map(|d| d.total.get(r).saturating_sub(d.needs.get(r))).sum();
    stored + carried + delivered
}

/// Cancelled before it's done (goods still on their way), a recruit or a building blueprint
/// gives every bit of its goods back.
#[test]
fn cancelling_a_recruit_or_a_blueprint_before_it_s_done_refunds_it() {
    let mut app = vs_game::build_app();
    hold_off_waves_here(&mut app);
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Pallet, column: IVec2::new(16, 0) });
    for _ in 0..60 {
        run(&mut app, 1.0);
        if pallets(&mut app).len() == 1 {
            break;
        }
    }
    // The goods out on the pallet, so they have to be carried.
    {
        let mut q = app.world.query::<(&mut Store, Option<&KeepBuilding>)>();
        let (mut food, mut wood) = (0, 0);
        for (mut s, keep) in q.iter_mut(&mut app.world) {
            if keep.is_some() {
                food += s.take(FOOD, u32::MAX);
                wood += s.take(WOOD, u32::MAX);
            }
        }
        for (mut s, keep) in q.iter_mut(&mut app.world) {
            if keep.is_none() {
                s.put(FOOD, food + 60);
                let _ = wood;
            }
        }
        // (And wood and stone in the keep for the houses: within its cellar's room, so what's
        // carried back has somewhere to go.)
        for (mut s, keep) in q.iter_mut(&mut app.world) {
            if keep.is_some() {
                s.items.add(WOOD, 60);
                s.items.add(STONE, 40);
            }
        }
    }
    run(&mut app, 0.5);
    let food0 = all_goods(&mut app, FOOD);
    for _ in 0..2 {
        send(&mut app, PlayerCommand::TrainWorker);
    }
    run(&mut app, 4.0);
    let orders: Vec<u32> = p0::<vs_game::orders::Orders>(&app.world).list.iter().filter(|o| o.label.contains("Train")).map(|o| o.id).collect();
    assert!(!orders.is_empty(), "the recruits are under way");
    for order in orders {
        send(&mut app, PlayerCommand::CancelOrder { order });
    }
    run(&mut app, 40.0);
    assert_eq!(all_goods(&mut app, FOOD), food0, "every bit of the food is back");

    // A house: cancelled while its materials are on their way, and (another) once it's going up.
    for building in [false, true] {
        let wait = if building { 0.0 } else { 3.0 };
        let (wood0, stone0) = (all_goods(&mut app, WOOD), all_goods(&mut app, STONE));
        let spots: Vec<IVec2> = (0..20).map(|i| IVec2::new(-12 - i * 3, 12)).collect();
        let house = place_somewhere(&mut app, BuildingKind::House, spots).expect("a house");
        run(&mut app, wait);
        // (Or once its first blocks are up.)
        let up = |app: &mut App| {
            buildings(app, BuildingKind::House).iter().find(|(n, _)| *n == house).map_or(0, |(_, b)| {
                let vw = app.world.resource::<vs_voxel::VoxelWorld>();
                b.blocks.iter().filter(|(p, blk)| vw.get(*p) == *blk).count()
            })
        };
        while building && up(&mut app) < 3 {
            run(&mut app, 0.5);
        }
        let order = p0::<vs_game::orders::Orders>(&app.world).list.iter().filter(|o| o.label.contains("House") || o.label.contains("materials")).map(|o| o.id).max().expect("its order");
        let built = buildings(&mut app, BuildingKind::House).iter().find(|(n, _)| *n == house).map(|(_, b)| {
            let vw = app.world.resource::<vs_voxel::VoxelWorld>();
            b.blocks.iter().filter(|(p, blk)| vw.get(*p) == *blk).count()
        });
        send(&mut app, PlayerCommand::CancelOrder { order });
        run(&mut app, 90.0);
        println!("house cancelled after {wait} s ({built:?} blocks up): wood {} -> {}, stone {} -> {}", wood0, all_goods(&mut app, WOOD), stone0, all_goods(&mut app, STONE));
        assert!(buildings(&mut app, BuildingKind::House).iter().all(|(n, _)| *n != house), "the blueprint is gone");
        assert_eq!((all_goods(&mut app, WOOD), all_goods(&mut app, STONE)), (wood0, stone0), "all its materials are back");
    }
}

/// Destroying: a finished house is taken down by workers and three quarters of what it cost
/// comes back (its blocks themselves yield nothing); a wall taken down gives three blocks in
/// four back.
#[test]
fn destroying_refunds_three_quarters() {
    let mut app = vs_game::build_app();
    hold_off_waves_here(&mut app);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 100);
    vs_game::storage::add_to_keep(&mut app.world, STONE, 100);
    run(&mut app, 0.5);
    let spots: Vec<IVec2> = (0..20).map(|i| IVec2::new(-12 - i * 3, 12)).collect();
    let house = place_somewhere(&mut app, BuildingKind::House, spots).expect("a house");
    for _ in 0..180 {
        run(&mut app, 1.0);
        if buildings(&mut app, BuildingKind::House).iter().any(|(n, b)| *n == house && b.complete) {
            break;
        }
    }
    assert!(buildings(&mut app, BuildingKind::House).iter().any(|(n, b)| *n == house && b.complete), "the house got built");
    let (wood0, stone0) = (all_goods(&mut app, WOOD), all_goods(&mut app, STONE));
    send(&mut app, PlayerCommand::DestroyBuilding { id: house });
    run(&mut app, 1.0);
    // Saved partway: it's still being taken down after a load.
    let json = vs_game::save::to_json(&mut app.world);
    assert!(json.contains("demolishing"), "the take-down is saved");
    let mut back = vs_game::save::load_json(&json).expect("loads");
    let mut q = back.world.query::<&vs_game::world_edits::Demolishing>();
    assert_eq!(q.iter(&back.world).count(), 1, "and loads");
    for _ in 0..240 {
        run(&mut app, 1.0);
        if buildings(&mut app, BuildingKind::House).is_empty() {
            break;
        }
    }
    assert!(buildings(&mut app, BuildingKind::House).is_empty(), "taken down");
    run(&mut app, 30.0); // (the last loads carried home)
    let cost = BuildingKind::House.cost();
    let get = |r| cost.0.iter().find(|(c, _)| *c == r).map_or(0, |(_, n)| *n);
    assert_eq!(all_goods(&mut app, WOOD), wood0 + get(WOOD) * 3 / 4, "three quarters of the wood back");
    assert_eq!(all_goods(&mut app, STONE), stone0 + get(STONE) * 3 / 4, "and of the stone");

    // A wall: about three blocks in four come back.
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(10, -8), to: IVec2::new(10, 8), height: 3, material: vs_game::materials::Material::StoneWall });
    run(&mut app, 150.0);
    let wall = app.world.resource::<vs_game::world::Blocks>().wall;
    let count = |app: &App| {
        let vw = app.world.resource::<vs_voxel::VoxelWorld>();
        (-8..=8).flat_map(|z| (0..80).map(move |y| vs_core::glam::IVec3::new(10, y, z))).filter(|p| vw.get(*p) == wall).count() as u32
    };
    let built = count(&app);
    assert!(built >= 40, "the wall went up: {built}");
    let stone1 = all_goods(&mut app, STONE);
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Deconstruct, min: IVec2::new(10, -8), max: IVec2::new(10, 8) });
    run(&mut app, 150.0);
    assert_eq!(count(&app), 0, "taken down");
    let back = all_goods(&mut app, STONE) - stone1;
    assert!(back * 100 >= built * 60 && back * 100 <= built * 90, "about three quarters back: {back} of {built}");
}
