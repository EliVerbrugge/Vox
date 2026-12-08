//! Game rules (`vs_sim::rules`): a match plays by the numbers its rules give, and keeps them in
//! its saves.

use crate::support::*;
use vs_core::App;
use vs_game::buildings::BuildingKind;
use vs_game::rules::Rules;
use vs_game::turrets::TurretKind;

/// Rules where soldiers are tough, workers frail and bolt turrets long-ranged.
fn custom_rules() -> Rules {
    let mut r = Rules::standard();
    r.name = "test".into();
    r.units.iter_mut().find(|u| u.id == "soldier").unwrap().health = 50.0;
    r.units.iter_mut().find(|u| u.id == "worker").unwrap().health = 4.0;
    r.structures.iter_mut().find(|s| s.id == "bolt_turret").unwrap().attacks[0].range = 30.0;
    assert_eq!(r.check(), Ok(()));
    r
}

fn app_with(rules: Rules) -> App {
    let config = vs_game::maps::GameConfig { rules, start: vs_game::maps::StartSettings { soldiers: 2, ..Default::default() }, ..Default::default() };
    let mut app = vs_game::build_app_with(&config);
    hold_off_waves(&mut app);
    app
}

fn max_health<C: bevy_ecs::component::Component>(app: &mut App) -> Vec<f32> {
    let mut q = app.world.query_filtered::<&vs_combat::Health, bevy_ecs::query::With<C>>();
    q.iter(&app.world).map(|h| h.max).collect()
}

/// Units start with their kind's health, and a turret built under the rules shoots as far as
/// they say.
#[test]
fn a_match_plays_by_its_rules() {
    let mut app = app_with(custom_rules());
    let soldiers = max_health::<vs_game::military::Soldier>(&mut app);
    let workers = max_health::<vs_game::workers::Worker>(&mut app);
    assert!(soldiers.len() == 2 && soldiers.iter().all(|&h| h == 50.0), "{soldiers:?}");
    assert!(!workers.is_empty() && workers.iter().all(|&h| h == 4.0), "{workers:?}");
    let turret = place_somewhere(&mut app, BuildingKind::Turret(TurretKind::Bolt), ring(8)).expect("a bolt turret");
    for _ in 0..60 {
        run(&mut app, 2.0);
        if complete(&mut app, turret) {
            break;
        }
    }
    assert!(complete(&mut app, turret), "built");
    run(&mut app, 0.5);
    let mut q = app.world.query::<(&vs_core::NetId, &vs_combat::Turret)>();
    let range = q.iter(&app.world).find(|(id, _)| **id == turret).map(|(_, t)| t.stats.range);
    assert_eq!(range, Some(30.0));
}

/// A save keeps the match's rules (and a standard game's save doesn't mention them).
#[test]
fn saves_keep_the_rules() {
    let mut app = app_with(custom_rules());
    run(&mut app, 1.0);
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(loaded.world.resource::<vs_game::maps::GameConfig>().rules, custom_rules());
    assert_eq!(loaded.world.resource::<vs_game::rules::RuleBook>().soldier.health, 50.0);
    assert!(max_health::<vs_game::military::Soldier>(&mut loaded).iter().all(|&h| h == 50.0));

    let mut standard = app_with(Rules::standard());
    let json = vs_game::save::to_json(&mut standard.world);
    assert!(!json.contains("\"rules\""), "standard rules aren't written out");
}

/// Rules the game can't run are refused when a config arrives from the wire.
#[test]
fn rules_the_game_cant_run_are_refused() {
    let mut r = Rules::standard();
    r.units.retain(|u| u.id != "brute");
    let wire: vs_game::maps::ConfigWire = (&vs_game::maps::GameConfig { rules: r, ..Default::default() }).into();
    let why = wire.to_config().expect_err("refused");
    assert!(why.contains("brute"), "{why}");
}

/// A game under the skirmish rules, with goods to train with and the first wave held off.
fn skirmish() -> App {
    let config = vs_game::maps::GameConfig { rules: Rules::preset("skirmish").unwrap(), ..Default::default() };
    let mut app = vs_game::build_app_with(&config);
    for (r, n) in [(vs_game::resources::WOOD, 100), (vs_game::resources::IRON, 20), (vs_game::resources::FOOD, 100)] {
        vs_game::storage::add_to_keep(&mut app.world, r, n);
    }
    hold_off_waves(&mut app);
    app
}

/// Player 0's fighters of the kind with this id: (id, health, where).
fn fighters(app: &mut App, kind: &str) -> Vec<(vs_core::NetId, f32, vs_core::glam::Vec3)> {
    let k = app.world.resource::<vs_game::rules::RuleBook>().find(kind).expect("a kind");
    let mut q = app.world.query::<(&vs_core::NetId, &vs_game::military::Soldier, &vs_combat::Health, &vs_physics::CharacterBody)>();
    q.iter(&app.world).filter(|(_, s, ..)| s.kind == k).map(|(id, _, h, b)| (*id, h.max, b.position)).collect()
}

/// A kind of the rules' own is trained like the game's own: its goods are brought, and it
/// steps out of the keep with its kind's numbers.
#[test]
fn players_train_kinds_of_the_rules_own() {
    let mut app = skirmish();
    let me = vs_game::players::PlayerId(0);
    let train = |kind: &str| vs_game::actions::Action::Train { unit: kind.into(), at: None };
    assert_eq!(vs_game::actions::plan(&mut app.world, me, &train("spearman")).cost.len(), 3, "its cost from the rules");
    assert!(vs_game::actions::plan(&mut app.world, me, &train("runner")).problem.is_some(), "not an enemy's kind");
    assert!(vs_game::actions::plan(&mut app.world, me, &train("dragon")).problem.is_some(), "nor one there isn't");
    send(&mut app, train("spearman").command());
    for _ in 0..30 {
        run(&mut app, 2.0);
        if !fighters(&mut app, "spearman").is_empty() {
            break;
        }
    }
    let spears = fighters(&mut app, "spearman");
    assert_eq!(spears.len(), 1, "a spearman");
    assert_eq!(spears[0].1, 30.0, "with a spearman's health");
}

/// A kind that doesn't move holds its ground when ordered elsewhere.
#[test]
fn a_kind_that_doesnt_move_stays_put() {
    let mut app = skirmish();
    send(&mut app, vs_game::actions::Action::Train { unit: "sentry".into(), at: None }.command());
    send(&mut app, vs_game::actions::Action::Train { unit: "spearman".into(), at: None }.command());
    for _ in 0..30 {
        run(&mut app, 2.0);
        if !fighters(&mut app, "sentry").is_empty() && !fighters(&mut app, "spearman").is_empty() {
            break;
        }
    }
    let (sentry, at) = (fighters(&mut app, "sentry")[0].0, fighters(&mut app, "sentry")[0].2);
    let spear = fighters(&mut app, "spearman")[0].0;
    let to = vs_core::glam::IVec2::new(at.x as i32 + 12, at.z as i32);
    send(&mut app, vs_game::commands::PlayerCommand::MoveUnits { units: vec![sentry, spear], to });
    run(&mut app, 8.0);
    let now = fighters(&mut app, "sentry")[0].2;
    assert!((now - at).length() < 0.5, "the sentry stayed: {at} → {now}");
    let spear_at = fighters(&mut app, "spearman")[0].2;
    assert!((spear_at.x - to.x as f32).abs() < 3.0, "the spearman went: {spear_at}");
}

/// The waves are made as the rules' table says: runners every other one from the first wave,
/// with a runner's health.
#[test]
fn waves_are_made_of_the_rules_kinds() {
    let mut app = skirmish();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 0.1 };
    }
    let runner = app.world.resource::<vs_game::rules::RuleBook>().find("runner").unwrap();
    let enemy = app.world.resource::<vs_game::rules::RuleBook>().find("enemy").unwrap();
    field_ready(&mut app);
    run(&mut app, 6.0);
    let mut q = app.world.query::<(&vs_game::enemy::Enemy, &vs_combat::Health)>();
    let all: Vec<(vs_game::rules::Kind, f32)> = q.iter(&app.world).map(|(e, h)| (e.kind, h.max)).collect();
    let runners: Vec<f32> = all.iter().filter(|(k, _)| *k == runner).map(|(_, h)| *h).collect();
    let enemies: Vec<f32> = all.iter().filter(|(k, _)| *k == enemy).map(|(_, h)| *h).collect();
    assert!(!runners.is_empty() && !enemies.is_empty(), "both kinds came: {all:?}");
    assert!(runners.iter().all(|&h| h == enemies[0] * 0.5), "runners have half an enemy's health: {all:?}");
}

/// A unit of the rules' own kind keeps its kind through a save.
#[test]
fn saves_keep_units_kinds() {
    let mut app = skirmish();
    send(&mut app, vs_game::actions::Action::Train { unit: "spearman".into(), at: None }.command());
    for _ in 0..30 {
        run(&mut app, 2.0);
        if !fighters(&mut app, "spearman").is_empty() {
            break;
        }
    }
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(fighters(&mut loaded, "spearman").len(), 1);
    assert_eq!(fighters(&mut loaded, "spearman")[0].1, 30.0);
}

/// A game under the wilds rules (bandit camps, raiders), waves held off.
fn wilds(tweak: impl FnOnce(&mut Rules)) -> App {
    let mut rules = Rules::preset("wilds").unwrap();
    tweak(&mut rules);
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { rules, ..Default::default() });
    hold_off_waves(&mut app);
    run(&mut app, 0.2);
    app
}

/// Each camp's guards: (id, where, alive).
fn guards(app: &mut App, camp: u16) -> Vec<(vs_core::NetId, vs_core::glam::Vec3, bool)> {
    let mut q = app.world.query::<(&vs_core::NetId, &vs_game::neutrals::Guard, &vs_physics::CharacterBody, &vs_combat::Health)>();
    q.iter(&app.world).filter(|(_, g, ..)| g.camp == camp).map(|(id, _, b, h)| (*id, b.position, !h.dead())).collect()
}

/// Camps are placed at the start, away from the keep, each with its guards, who belong to no
/// player's waves.
#[test]
fn camps_are_placed_away_from_the_keeps_with_their_guards() {
    let mut app = wilds(|_| {});
    let camps = app.world.resource::<vs_game::neutrals::Camps>().clone();
    assert!(camps.placed && !camps.list.is_empty() && camps.list.len() <= 4, "{} camps", camps.list.len());
    let keep = p0::<vs_game::keep::Keep>(&app.world).clone();
    for (i, c) in camps.list.iter().enumerate() {
        assert!(keep.distance_xz(c.at.as_vec3()) >= 70.0, "camp {i} is far from the keep");
        assert_eq!(guards(&mut app, i as u16).len(), 5, "camp {i} has its guards");
    }
    let mut q = app.world.query_filtered::<(), (bevy_ecs::query::With<vs_game::neutrals::Guard>, bevy_ecs::query::With<vs_game::enemy::WaveOf>)>();
    assert_eq!(q.iter(&app.world).count(), 0, "no guard is in anyone's wave");
    // The standard rules have no camps.
    let mut std = app_with(Rules::standard());
    run(&mut std, 0.2);
    assert!(std.world.resource::<vs_game::neutrals::Camps>().list.is_empty());
}

/// Guards go for a worker who comes near, and back to their post once it's gone.
#[test]
fn guards_attack_who_comes_near_and_go_back() {
    let mut app = wilds(|_| {});
    let camp = app.world.resource::<vs_game::neutrals::Camps>().list[0].clone();
    let near = camp.at.as_vec3() + vs_core::glam::Vec3::new(6.0, 0.0, 0.0);
    vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), near);
    let worker = {
        let mut q = app.world.query::<(&vs_core::NetId, &vs_physics::CharacterBody, &vs_game::workers::Worker)>();
        q.iter(&app.world).min_by(|a, b| a.1.position.distance(near).total_cmp(&b.1.position.distance(near))).map(|(id, ..)| *id).unwrap()
    };
    let hp = |app: &mut App| {
        let mut q = app.world.query::<(&vs_core::NetId, &vs_combat::Health)>();
        q.iter(&app.world).find(|(id, _)| **id == worker).map(|(_, h)| h.hp)
    };
    let full = hp(&mut app).unwrap();
    run(&mut app, 4.0);
    assert!(hp(&mut app).is_none_or(|h| h < full), "the worker was attacked");
    // Gone: the guards walk back to their posts.
    let mut q = app.world.query::<(bevy_ecs::entity::Entity, &vs_core::NetId)>();
    if let Some((e, _)) = q.iter(&app.world).find(|(_, id)| **id == worker) {
        app.world.despawn(e);
    }
    run(&mut app, 10.0);
    let mut q = app.world.query::<(&vs_game::neutrals::Guard, &vs_physics::CharacterBody)>();
    for (g, b) in q.iter(&app.world).filter(|(g, _)| g.camp == 0) {
        let d = vs_core::glam::Vec2::new(b.position.x - g.post.x, b.position.z - g.post.z).length();
        assert!(d < 2.5, "a guard back near its post ({d:.1} away)");
    }
}

/// Clearing a camp gives its reward to the player whose unit is near.
#[test]
fn clearing_a_camp_gives_its_reward() {
    let mut app = wilds(|_| {});
    let camp = app.world.resource::<vs_game::neutrals::Camps>().list[0].clone();
    vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), camp.at.as_vec3() + vs_core::glam::Vec3::new(20.0, 0.0, 0.0));
    let gold = |app: &App| p0::<vs_game::resources::Stockpile>(&app.world).0.get(vs_game::resources::GOLD);
    let before = gold(&app);
    let mut q = app.world.query::<(&vs_game::neutrals::Guard, &mut vs_combat::Health)>();
    for (_, mut h) in q.iter_mut(&mut app.world).filter(|(g, _)| g.camp == 0) {
        h.hp = 0.0;
    }
    run(&mut app, 0.5);
    assert!(app.world.resource::<vs_game::neutrals::Camps>().list[0].cleared);
    assert_eq!(gold(&app), before + 6, "the camp's gold");
}

/// Roamers set out when the rules say, and aren't anyone's wave.
#[test]
fn roamers_set_out_on_time_and_are_nobodys_wave() {
    let mut app = wilds(|r| {
        r.neutrals.roamers[0].start = 2.0;
        r.neutrals.roamers[0].interval = 60.0;
    });
    let roamers = |app: &mut App| {
        let mut q = app.world.query_filtered::<(), (bevy_ecs::query::With<vs_game::enemy::Enemy>, bevy_ecs::query::Without<vs_game::neutrals::Guard>, bevy_ecs::query::Without<vs_game::enemy::WaveOf>)>();
        q.iter(&app.world).count()
    };
    assert_eq!(roamers(&mut app), 0);
    run(&mut app, 3.0);
    assert_eq!(roamers(&mut app), 4, "a band of four");
    let waves = p0::<vs_game::enemy::Waves>(&app.world).clone();
    assert_eq!(waves.wave, 0, "no wave started");
}

/// Camps, their guards and the roamers sent are kept in a save.
#[test]
fn saves_keep_the_camps() {
    let mut app = wilds(|_| {});
    let camps = app.world.resource::<vs_game::neutrals::Camps>().clone();
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    run(&mut loaded, 0.2);
    assert_eq!(*loaded.world.resource::<vs_game::neutrals::Camps>(), camps, "the same camps, not placed again");
    assert_eq!(guards(&mut loaded, 0).len(), 5);
}

/// A house under rules that make houses 5x5: placed, built and kept at that size.
#[test]
fn buildings_take_the_footprint_the_rules_give() {
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { rules: Rules::preset("grand halls").unwrap(), ..Default::default() });
    hold_off_waves(&mut app);
    for (r, n) in [(vs_game::resources::WOOD, 200), (vs_game::resources::STONE, 200)] {
        vs_game::storage::add_to_keep(&mut app.world, r, n);
    }
    let house = place_somewhere(&mut app, BuildingKind::House, ring(12)).expect("room for a big house");
    let b = buildings(&mut app, BuildingKind::House).into_iter().find(|(id, _)| *id == house).unwrap().1;
    assert_eq!(b.size(), vs_core::glam::IVec2::new(5, 5));
    let (lo, hi) = b.footprint();
    assert_eq!(hi - lo, vs_core::glam::IVec2::new(4, 4));
    for _ in 0..90 {
        run(&mut app, 2.0);
        if complete(&mut app, house) {
            break;
        }
    }
    assert!(complete(&mut app, house), "built");
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    let kept = buildings(&mut loaded, BuildingKind::House).into_iter().find(|(id, _)| *id == house).unwrap().1;
    assert_eq!(kept.size(), vs_core::glam::IVec2::new(5, 5), "the save keeps its size");
}

/// Footprints outside a kind's limits, and structures the game doesn't have, are refused.
#[test]
fn footprints_outside_the_limits_are_refused() {
    let mut r = Rules::standard();
    r.structures.iter_mut().find(|s| s.id == "house").unwrap().footprint = Some([2, 3]);
    assert!(r.check().unwrap_err().contains("house"));
    let mut r = Rules::standard();
    r.structures.iter_mut().find(|s| s.id == "fortress").unwrap().footprint = Some([12, 12]);
    assert!(r.check().unwrap_err().contains("fortress"));
    let mut r = Rules::standard();
    let mut castle = r.structures.iter().find(|s| s.id == "house").unwrap().clone();
    castle.id = "castle".into();
    r.structures.push(castle);
    assert!(r.check().unwrap_err().contains("castle"));
}

/// A game under the outposts rules (structures of their own), with goods, waves held off.
fn outposts() -> App {
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { rules: Rules::preset("outposts").unwrap(), ..Default::default() });
    hold_off_waves(&mut app);
    for (r, n) in [(vs_game::resources::WOOD, 300), (vs_game::resources::STONE, 300)] {
        vs_game::storage::add_to_keep(&mut app.world, r, n);
    }
    app
}

/// Place a structure kind by id somewhere round the keep; its building's id.
fn place_structure(app: &mut App, id: &str) -> Option<vs_core::NetId> {
    let before: Vec<vs_core::NetId> = { let mut q = app.world.query::<(&vs_core::NetId, &vs_game::buildings::Building)>(); q.iter(&app.world).map(|(n, _)| *n).collect() };
    for c in ring(8).into_iter().chain(ring(12)).chain(ring(16)) {
        send(app, vs_game::commands::PlayerCommand::PlaceStructure { id: id.into(), column: c });
        run(app, 0.1);
        let mut q = app.world.query::<(&vs_core::NetId, &vs_game::buildings::Building)>();
        if let Some(n) = q.iter(&app.world).map(|(n, _)| *n).find(|n| !before.contains(n)) {
            return Some(n);
        }
    }
    None
}

fn building(app: &mut App, id: vs_core::NetId) -> vs_game::buildings::Building {
    let mut q = app.world.query::<(&vs_core::NetId, &vs_game::buildings::Building)>();
    q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, b)| b.clone()).unwrap()
}

fn finish(app: &mut App, id: vs_core::NetId) -> bool {
    for _ in 0..90 {
        run(app, 2.0);
        if complete(app, id) {
            return true;
        }
    }
    false
}

/// A structure kind of the rules' own is built like its base, with its own footprint, cost and
/// numbers: a longhouse is a 4x6 house with room for eight, kept through a save.
#[test]
fn structure_kinds_of_the_rules_own_are_built_with_their_numbers() {
    let mut app = outposts();
    let me = vs_game::players::PlayerId(0);
    let cap = |app: &mut App| vs_game::players::population::of(&mut app.world, vs_game::players::PlayerId(0)).cap;
    let before = cap(&mut app);
    let plan = vs_game::actions::plan(&mut app.world, me, &vs_game::actions::Action::PlaceStructure { structure: "longhouse".into(), at: [0, 13] });
    assert!(plan.cost.contains(&(vs_game::actions::Resource::Wood, 40)), "its own cost: {:?}", plan.cost);
    let id = place_structure(&mut app, "longhouse").expect("a longhouse");
    let b = building(&mut app, id);
    assert_eq!((b.kind, b.size()), (BuildingKind::House, vs_core::glam::IVec2::new(4, 6)), "a house, 4x6");
    assert!(finish(&mut app, id), "built");
    assert_eq!(cap(&mut app), before + 8, "room for eight more");
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(building(&mut loaded, id).structure, b.structure, "still a longhouse");
    assert_eq!(cap(&mut loaded), before + 8);
}

/// A watchtower is a bolt turret with its own attack; town centers hold what the rules say.
#[test]
fn turret_and_store_numbers_come_from_the_rules() {
    let mut app = outposts();
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = vs_game::keep::LOGISTICS_LEVEL;
    for (r, n) in [(vs_game::resources::IRON, 30), (vs_game::resources::GOLD, 20)] {
        vs_game::storage::add_to_keep(&mut app.world, r, n);
    }
    // (More hands: a town center is a big build.)
    let keep = p0::<vs_game::keep::Keep>(&app.world).center();
    for _ in 0..10 {
        vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), keep + vs_core::glam::Vec3::new(4.0, 0.0, 0.0));
    }
    let tower = place_structure(&mut app, "watchtower").expect("a watchtower");
    let hall = place_structure(&mut app, "town_center").expect("a town center");
    assert!(finish(&mut app, tower) && finish(&mut app, hall), "built");
    run(&mut app, 0.5);
    let mut q = app.world.query::<(&vs_core::NetId, &vs_combat::Turret)>();
    let range = q.iter(&app.world).find(|(n, _)| **n == tower).map(|(_, t)| t.stats.range);
    assert_eq!(range, Some(20.0), "a watchtower's range");
    let mut q = app.world.query::<(&vs_core::NetId, &vs_game::storage::Store)>();
    let capacity = q.iter(&app.world).find(|(n, _)| **n == hall).map(|(_, s)| s.capacity);
    assert_eq!(capacity, Some(500), "a town center's capacity under these rules");
    // Kinds built on retired buildings are refused.
    let mut r = Rules::preset("outposts").unwrap();
    let mut camp = r.structures.iter().find(|s| s.id == "granary").unwrap().clone();
    camp.id = "depot".into();
    camp.base = Some("mining_camp".into());
    r.structures.push(camp);
    assert!(r.check().unwrap_err().contains("no longer built"));
}
