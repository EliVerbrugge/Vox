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
