//! Economy tier 2, end to end: buildings get built by workers and do their jobs.

use crate::support::*;
use bevy_ecs::entity::Entity;
use vs_combat::Turret;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::buildings::{Building, BuildingKind};
use vs_game::commands::PlayerCommand;
use vs_game::storage::Store;
use vs_game::resources::{FOOD, IRON, STONE, Stockpile, WOOD};
use vs_game::turrets::TurretKind;

fn buildings(app: &mut App) -> Vec<(Entity, Building)> {
    let mut q = app.world.query::<(Entity, &Building)>();
    q.iter(&app.world).map(|(e, b)| (e, b.clone())).collect()
}

fn find(app: &mut App, kind: BuildingKind, near: IVec2) -> Option<(Entity, Building)> {
    buildings(app).into_iter().find(|(_, b)| {
        let (lo, hi) = b.footprint();
        b.kind == kind && near.cmpge(lo - IVec2::ONE).all() && near.cmple(hi + IVec2::ONE).all()
    })
}

#[test]
fn camps_farms_and_power() {
    let mut app = vs_game::build_app();
    {
        // Goods go into the keep's cellar.
        vs_game::storage::add_to_keep(&mut app.world, WOOD, 200);
        vs_game::storage::add_to_keep(&mut app.world, STONE, 100);
        vs_game::storage::add_to_keep(&mut app.world, IRON, 10);
    }
    // Windmills and blast turrets need the electricity upgrade.
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::ELECTRICITY_LEVEL;
    run(&mut app, 0.5);

    let blast = BuildingKind::Turret(TurretKind::Blast);
    let orders = [
        (BuildingKind::Farm, IVec2::new(7, 7)),
        (BuildingKind::LumberCamp, IVec2::new(-7, 7)),
        (BuildingKind::Windmill, IVec2::new(7, -7)),
        (blast, IVec2::new(9, -7)),  // in range of the windmill
        (blast, IVec2::new(-12, 7)), // far from it
    ];
    let wood_before = app.world.resource::<Stockpile>().0.get(WOOD);
    for (kind, column) in orders {
        send(&mut app, PlayerCommand::PlaceBuilding { kind, column });
    }
    run(&mut app, 0.5);
    assert_eq!(buildings(&mut app).len(), 5, "all five blueprints placed");
    assert!(app.world.resource::<Stockpile>().0.get(WOOD) < wood_before, "materials claimed up front");

    run(&mut app, 120.0);
    for (_, b) in buildings(&mut app) {
        assert!(b.complete, "{} should be finished", b.kind.name());
    }

    // The lumber camp stores wood (only).
    let (camp, _) = find(&mut app, BuildingKind::LumberCamp, IVec2::new(-7, 7)).unwrap();
    let store = app.world.get::<Store>(camp).expect("camp stores goods");
    assert!(store.space_for(WOOD) > 0 && store.space_for(STONE) == 0);

    // Power: the turret near the windmill runs, the far one doesn't.
    let (near, _) = find(&mut app, blast, IVec2::new(9, -7)).unwrap();
    let (far, _) = find(&mut app, blast, IVec2::new(-12, 7)).unwrap();
    assert!(app.world.get::<Turret>(near).unwrap().enabled, "powered by the windmill");
    assert!(!app.world.get::<Turret>(far).unwrap().enabled, "out of range: no power");

    // The farm ripens, gets harvested, and food reaches the stockpile.
    let food_before = app.world.resource::<Stockpile>().0.get(FOOD);
    // (Crops take FARM_GROW_SECS to ripen, then the harvest has to be carried in.)
    run(&mut app, vs_game::buildings::FARM_GROW_SECS + 40.0);
    let food_after = app.world.resource::<Stockpile>().0.get(FOOD);
    assert!(food_after > food_before, "harvest delivered food: {food_before} -> {food_after}");

    // Food pays for new workers.
    let workers_before = {
        let mut q = app.world.query_filtered::<(), bevy_ecs::query::With<vs_game::workers::Worker>>();
        q.iter(&app.world).count()
    };
    send(&mut app, PlayerCommand::TrainWorker);
    run(&mut app, 0.5);
    let mut q = app.world.query_filtered::<(), bevy_ecs::query::With<vs_game::workers::Worker>>();
    assert_eq!(q.iter(&app.world).count(), workers_before + 1);
    assert!(app.world.resource::<Stockpile>().0.get(FOOD) < food_after);
}

#[test]
fn trading_posts_swap_goods_for_gold_at_prices_that_shift_and_recover() {
    use vs_core::NetId;
    use vs_game::resources::GOLD;
    use vs_game::trade::Market;
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    vs_game::storage::add_to_keep(&mut app.world, WOOD, 200);
    vs_game::storage::add_to_keep(&mut app.world, STONE, 40);
    let have = |app: &App, r| app.world.resource::<Stockpile>().0.get(r);
    run(&mut app, 0.5);
    // No trading post, no trade.
    let gold = have(&app, GOLD);
    send(&mut app, PlayerCommand::Trade { post: NetId(9_999_999), resource: WOOD, buy: false });
    run(&mut app, 0.2);
    assert_eq!(have(&app, GOLD), gold, "nothing to trade at");

    // Trading posts come with the electricity upgrade.
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::ELECTRICITY_LEVEL;
    let post = place_somewhere(&mut app, BuildingKind::TradingPost, ring(8).into_iter().chain(ring(10))).expect("trading post placed");
    for _ in 0..40 {
        run(&mut app, 3.0);
        if complete(&mut app, post) {
            break;
        }
    }
    assert!(complete(&mut app, post), "trading post built");
    // Its card offers a sell and a buy button for each good.
    app.world.resource_mut::<vs_game::controls::Controls>().selected_building = Some(post);
    run_with_frames(&mut app, 0.1);
    let trades = app.world.resource::<vs_game::hud::HudState>().building.as_ref().expect("card shown").trades.clone();
    assert_eq!(trades.len(), 8);
    assert_eq!(trades[0].label, "Sell 8 🪵 wood → 1 🪙");
    assert!(trades[0].available && !trades[1].available, "wood to sell, no gold to buy with");

    // Three sales of wood: 8, then 9, then 10 wood for a gold each.
    let (gold, wood) = (have(&app, GOLD), have(&app, WOOD));
    for _ in 0..3 {
        send(&mut app, PlayerCommand::Trade { post, resource: WOOD, buy: false });
    }
    run(&mut app, 0.2);
    assert_eq!(have(&app, GOLD), gold + 3);
    assert_eq!(have(&app, WOOD), wood - 27, "each sale asks for more wood");
    // Buying stone with one of them: 5 stone a gold.
    let stone = have(&app, STONE);
    send(&mut app, PlayerCommand::Trade { post, resource: STONE, buy: true });
    run(&mut app, 0.2);
    assert_eq!((have(&app, GOLD), have(&app, STONE)), (gold + 2, stone + 5));
    // Can't spend gold you don't have.
    for _ in 0..(gold + 5) {
        send(&mut app, PlayerCommand::Trade { post, resource: IRON, buy: true });
    }
    run(&mut app, 0.2);
    assert_eq!(have(&app, GOLD), 0, "bought until the gold ran out");

    // Prices drift back.
    assert_eq!(app.world.resource::<Market>().sold[0], 3);
    run(&mut app, 50.0);
    assert_eq!(app.world.resource::<Market>().sold[0], 0, "wood prices recovered");
}
