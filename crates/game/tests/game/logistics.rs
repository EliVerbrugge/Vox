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
