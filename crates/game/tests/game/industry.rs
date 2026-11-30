//! Economy tier 4 (keep level 4): the blacksmith forges metal bars, which blast turrets, the
//! top turret upgrades and merchants want.

use crate::support::*;
use vs_core::NetId;
use vs_game::buildings::BuildingKind;
use vs_game::commands::PlayerCommand;
use vs_game::maps::GameConfig;
use vs_game::resources::{BARS, IRON, STONE, Stockpile, WOOD};
use vs_game::storage::add_to_keep;

fn creative() -> vs_core::App {
    vs_game::build_app_with(&GameConfig { creative: true, ..Default::default() })
}

fn forge_of(app: &mut vs_core::App, id: NetId) -> vs_game::forge::Forge {
    let mut q = app.world.query::<(&NetId, &vs_game::forge::Forge)>();
    q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, f)| f.clone()).expect("a forge")
}

#[test]
fn the_blacksmith_needs_keep_level_4() {
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 100);
    add_to_keep(&mut app.world, STONE, 60);
    add_to_keep(&mut app.world, IRON, 20);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    assert!(place_somewhere(&mut app, BuildingKind::Blacksmith, ring(9).into_iter().take(20)).is_none(), "locked below level 4");
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::INDUSTRY_LEVEL;
    assert!(place_somewhere(&mut app, BuildingKind::Blacksmith, ring(9)).is_some(), "unlocked at level 4");
}

#[test]
fn smiths_forge_bars_from_iron_and_wood() {
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 120);
    add_to_keep(&mut app.world, STONE, 60);
    add_to_keep(&mut app.world, IRON, 36);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::INDUSTRY_LEVEL;
    run(&mut app, 0.5);
    let smithy = place_somewhere(&mut app, BuildingKind::Blacksmith, ring(9)).expect("blacksmith placed");
    run(&mut app, 120.0);
    assert!(complete(&mut app, smithy), "blacksmith built");
    // Nobody works there until smiths are assigned.
    run(&mut app, 10.0);
    assert_eq!(app.world.resource::<Stockpile>().0.get(BARS), 0);
    for _ in 0..3 {
        send(&mut app, PlayerCommand::AdjustSmiths { building: smithy, delta: 1 });
    }
    // One too many: still three.
    send(&mut app, PlayerCommand::AdjustSmiths { building: smithy, delta: 1 });
    run(&mut app, 0.5);
    assert_eq!(forge_of(&mut app, smithy).assigned, vs_game::forge::MAX_SMITHS);
    // Its card: smiths and stock, buttons for one fewer / one more.
    app.world.resource_mut::<vs_game::controls::Controls>().selected_building = Some(smithy);
    run_with_frames(&mut app, 0.1);
    let card = app.world.resource::<vs_game::hud::HudState>().building.clone().expect("card shown");
    assert!(card.detail.starts_with("Smiths 3/3"), "{}", card.detail);
    let labels: Vec<_> = card.actions.iter().map(|b| (b.label.as_str(), b.available)).collect();
    assert_eq!(labels, [("− Smith", true), ("+ Smith", false)]);
    run(&mut app, 150.0);
    let bars = app.world.resource::<Stockpile>().0.get(BARS);
    let iron = app.world.resource::<Stockpile>().0.get(IRON);
    // 36 iron (after the blacksmith's 6) makes 15 bars at 2 each.
    assert!(bars >= 10, "bars forged: {bars} (iron left {iron})");
    assert!(iron + bars * vs_game::forge::BAR_IRON <= 30, "each bar used its iron: {bars} bars, {iron} iron left");

    // Sending the smiths home stops the forging.
    for _ in 0..3 {
        send(&mut app, PlayerCommand::AdjustSmiths { building: smithy, delta: -1 });
    }
    run(&mut app, 20.0);
    let now = app.world.resource::<Stockpile>().0.get(BARS);
    run(&mut app, 30.0);
    assert_eq!(app.world.resource::<Stockpile>().0.get(BARS), now, "no smiths, no bars");
}

#[test]
fn a_saved_blacksmith_keeps_its_smiths() {
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 120);
    add_to_keep(&mut app.world, STONE, 60);
    add_to_keep(&mut app.world, IRON, 20);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::INDUSTRY_LEVEL;
    run(&mut app, 0.5);
    let smithy = place_somewhere(&mut app, BuildingKind::Blacksmith, ring(9)).expect("blacksmith placed");
    run(&mut app, 120.0);
    send(&mut app, PlayerCommand::AdjustSmiths { building: smithy, delta: 1 });
    send(&mut app, PlayerCommand::AdjustSmiths { building: smithy, delta: 1 });
    run(&mut app, 30.0);
    let before = forge_of(&mut app, smithy);
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(forge_of(&mut loaded, smithy), before);
}

#[test]
fn blast_turrets_need_bars() {
    let cost = BuildingKind::Turret(vs_game::turrets::TurretKind::Blast).cost();
    assert!(cost.0.iter().any(|&(r, n)| r == BARS && n > 0), "blast turret costs bars: {cost:?}");
    assert_eq!(BuildingKind::Turret(vs_game::turrets::TurretKind::Blast).keep_level(), vs_game::keep::INDUSTRY_LEVEL);
}

#[test]
fn top_workshop_levels_cost_bars_and_need_keep_level_4() {
    use vs_game::resources::GOLD;
    use vs_game::workshop::{TurretUpgrades, Upgrade};
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 60);
    add_to_keep(&mut app.world, STONE, 40);
    add_to_keep(&mut app.world, IRON, 10);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::LOGISTICS_LEVEL;
    run(&mut app, 0.5);
    let shop = place_somewhere(&mut app, BuildingKind::Workshop, ring(9)).expect("workshop placed");
    run(&mut app, 120.0);
    assert!(complete(&mut app, shop), "workshop built");
    app.world.resource_mut::<TurretUpgrades>().damage = 3;
    add_to_keep(&mut app.world, GOLD, 40);
    add_to_keep(&mut app.world, BARS, 20);
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::Research { workshop: shop, upgrade: Upgrade::Damage });
    run(&mut app, 0.5);
    assert_eq!(app.world.resource::<TurretUpgrades>().damage, 3, "level 4 is locked below keep level 4");
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::INDUSTRY_LEVEL;
    send(&mut app, PlayerCommand::Research { workshop: shop, upgrade: Upgrade::Damage });
    run(&mut app, 0.5);
    assert_eq!(app.world.resource::<TurretUpgrades>().damage, 4, "level 4 bought");
    let bars = app.world.resource::<Stockpile>().0.get(BARS);
    assert_eq!(bars, 20 - Upgrade::Damage.cost(4).0.iter().find(|(r, _)| *r == BARS).unwrap().1, "paid in bars");
}

#[test]
fn merchants_buy_metal_bars_for_gold() {
    use vs_game::resources::GOLD;
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 60);
    add_to_keep(&mut app.world, STONE, 30);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::ELECTRICITY_LEVEL;
    run(&mut app, 0.5);
    let post = place_somewhere(&mut app, BuildingKind::TradingPost, ring(9)).expect("trading post placed");
    run(&mut app, 120.0);
    assert!(complete(&mut app, post), "trading post built");
    add_to_keep(&mut app.world, BARS, 10);
    run(&mut app, 0.5);
    let gold = app.world.resource::<Stockpile>().0.get(GOLD);
    send(&mut app, PlayerCommand::Trade { post, resource: BARS, buy: false });
    run(&mut app, 0.5);
    let s = &app.world.resource::<Stockpile>().0;
    assert_eq!((s.get(BARS), s.get(GOLD)), (5, gold + 15), "5 bars sold for 15 gold");
}

#[test]
fn the_wilds_have_neutral_markets() {
    let app = creative();
    let markets = app.world.resource::<vs_game::markets::NeutralMarkets>().0.clone();
    for m in &markets {
        println!("{} at {}", m.name, m.center);
    }
    assert!(markets.len() >= 3, "markets: {markets:?}");
    let (world, blocks) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_game::world::Blocks>());
    for m in &markets {
        let d = (m.center.x as f32).hypot(m.center.z as f32);
        assert!(d >= 230.0, "{} is out in the wilds ({d:.0} away)", m.name);
        assert_eq!(world.get(m.center - vs_core::glam::IVec3::Y), blocks.cobblestone, "{}'s stall stands there", m.name);
    }
    // Older worlds keep exactly what they had: no markets.
    let world = vs_game::maps::WorldSettings { terrain_features: 3, ..Default::default() };
    let old = vs_game::build_app_with(&GameConfig { world, creative: true, ..Default::default() });
    assert!(old.world.resource::<vs_game::markets::NeutralMarkets>().0.is_empty());
}

#[test]
fn trade_carts_bring_gold_home_from_a_market() {
    use vs_game::markets::{NeutralMarkets, Trader, trip_gold};
    use vs_game::nav::{Goal, Navigation};
    use vs_game::resources::GOLD;
    let mut app = creative();
    add_to_keep(&mut app.world, WOOD, 120);
    add_to_keep(&mut app.world, STONE, 40);
    add_to_keep(&mut app.world, GOLD, 10);
    app.world.resource_mut::<vs_game::keep::Keep>().level = vs_game::keep::INDUSTRY_LEVEL;
    run(&mut app, 0.5);
    let post = place_somewhere(&mut app, BuildingKind::TradingPost, ring(9)).expect("trading post placed");
    run(&mut app, 120.0);
    assert!(complete(&mut app, post), "trading post built");
    let at = buildings(&mut app, BuildingKind::TradingPost)[0].1.center();
    // A market there's a road to (others may be across a river).
    let markets = app.world.resource::<NeutralMarkets>().0.clone();
    let reachable = |app: &vs_core::App, i: usize| {
        let c = markets[i].center;
        let nav = app.world.resource::<Navigation>();
        let from = vs_core::glam::Vec3::new(at.x + 2.0, nav.ground(at.x + 2.0, at.z).unwrap_or(0) as f32, at.z);
        nav.find_path_within(from, Goal::Near { column: vs_core::glam::IVec2::new(c.x, c.z), radius: 4, level: None }, vs_game::markets::TRIP_SEARCH).is_some()
    };
    let i = (0..markets.len()).find(|&i| reachable(&app, i)).expect("a market with a road to it");
    let per_trip = trip_gold(vs_game::markets::distance(at, &markets[i]));
    // The post's card has a button per market, saying how far it is and what a trip pays.
    app.world.resource_mut::<vs_game::controls::Controls>().selected_building = Some(post);
    run_with_frames(&mut app, 0.1);
    let card = app.world.resource::<vs_game::hud::HudState>().building.clone().expect("card shown");
    let button = card.actions.iter().find(|b| b.code == vs_game::hud::UI_MARKET + i as u8).expect("market button");
    assert!(button.label.contains(&markets[i].name) && button.label.contains(&format!("{per_trip} 🪙/trip")) && button.available, "{}", button.label);
    let gold = app.world.resource::<Stockpile>().0.get(GOLD);
    send(&mut app, PlayerCommand::SendTradeCart { post, market: i as u8 });
    run(&mut app, 60.0);
    let mut q = app.world.query::<&Trader>();
    assert_eq!(q.iter(&app.world).count(), 1, "trade cart built");
    let paid = gold - vs_game::markets::trade_cart_cost().0.iter().find(|(r, _)| *r == GOLD).unwrap().1;
    // There and back (a few hundred blocks each way).
    run(&mut app, 600.0);
    let now = app.world.resource::<Stockpile>().0.get(GOLD);
    println!("market {} ({:.0} away): {per_trip} gold a trip; gold {paid} -> {now}", markets[i].name, vs_game::markets::distance(at, &markets[i]));
    assert!(now >= paid + per_trip, "a trip's gold came home: {paid} -> {now} ({per_trip} a trip)");
}
