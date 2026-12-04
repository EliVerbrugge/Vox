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
