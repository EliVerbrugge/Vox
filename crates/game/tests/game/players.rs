//! Multiplayer phase 2: several players in one world, each with their own keep, stock, workers
//! and buildings, and commands that only act for the player who gave them.

use crate::support::*;
use vs_core::glam::{IVec2, Vec2};
use vs_core::{App, NetId};
use vs_game::buildings::BuildingKind;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::keep::Keep;
use vs_game::maps::{GameConfig, WorldSettings};
use vs_game::players::{Owner, PerPlayer, PlayerId};
use vs_game::resources::{Stockpile, WOOD};

fn match_of(players: u8) -> App {
    vs_game::build_app_with(&GameConfig { players, world: WorldSettings::for_players(players), creative: true, ..Default::default() })
}

fn send_as(app: &mut App, player: u8, c: PlayerCommand) {
    app.world.resource_mut::<CommandQueue>().push_as(PlayerId(player), c);
}

fn keeps(app: &App) -> Vec<Keep> {
    app.world.resource::<PerPlayer<Keep>>().0.clone()
}

#[test]
fn every_player_gets_a_keep_on_dry_ground_round_a_ring() {
    let mut app = match_of(4);
    let keeps = keeps(&app);
    assert_eq!(keeps.len(), 4);
    let at = |k: &Keep| Vec2::new(k.base.x as f32, k.base.z as f32);
    for (i, a) in keeps.iter().enumerate() {
        println!("keep {i} at {}", a.base);
        assert!(at(a).length() > 250.0, "keep {i} is out on the ring ({:.0} from the middle)", at(a).length());
        for b in &keeps[i + 1..] {
            assert!(at(a).distance(at(b)) > 300.0, "keeps far apart: {} and {}", a.base, b.base);
        }
    }
    // Each keep stands on its own flattened, dry patch, with its owner's cellar.
    let nav = app.world.resource::<vs_game::nav::Navigation>();
    for k in &keeps {
        for d in [IVec2::new(6, 0), IVec2::new(-6, 0), IVec2::new(0, 6), IVec2::new(0, -6)] {
            let c = IVec2::new(k.base.x, k.base.z) + d;
            assert!(!nav.is_water(c) && nav.surface_at(c).is_some(), "dry ground beside the keep at {}", k.base);
        }
    }
    let mut q = app.world.query_filtered::<&Owner, bevy_ecs::query::With<vs_game::keep::KeepBuilding>>();
    let mut owners: Vec<u8> = q.iter(&app.world).map(|o| o.0.0).collect();
    owners.sort();
    assert_eq!(owners, [0, 1, 2, 3], "a cellar each");
    // Workers start at their own keep.
    let mut q = app.world.query::<(&Owner, &vs_physics::CharacterBody, &vs_game::workers::Worker)>();
    for (o, body, _) in q.iter(&app.world) {
        let k = &keeps[o.0.index()];
        assert!(Vec2::new(body.position.x - k.base.x as f32, body.position.z - k.base.z as f32).length() < 12.0, "player {}'s worker starts by their keep", o.0.0);
    }
    assert_eq!(app.world.resource::<PerPlayer<Stockpile>>().len(), 4);
}

#[test]
fn bigger_matches_get_bigger_maps() {
    let half = |n| match_of(n).world.resource::<vs_game::world::WorldBounds>().half_chunks;
    assert_eq!(half(1), WorldSettings::default().half_chunks);
    assert!(half(4) > half(2) && half(8) > half(4));
}

#[test]
fn commands_act_for_the_player_who_gave_them() {
    let mut app = match_of(2);
    run(&mut app, 0.5);
    let k1 = keeps(&app)[1].clone();
    let wood = |app: &App, p: u8| app.world.resource::<PerPlayer<Stockpile>>()[PlayerId(p)].0.get(WOOD);
    let (w0, w1) = (wood(&app, 0), wood(&app, 1));
    // Player 1 lays a farm by their keep: theirs, paid from their stock.
    send_as(&mut app, 1, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(k1.base.x + 8, k1.base.z + 8) });
    run(&mut app, 0.5);
    let farms = buildings(&mut app, BuildingKind::Farm);
    assert_eq!(farms.len(), 1, "farm placed");
    let farm: NetId = farms[0].0;
    assert_eq!(vs_game::players::owner_of(&mut app.world, farm), Some(PlayerId(1)));
    assert!(wood(&app, 1) < w1 && wood(&app, 0) == w0, "paid by player 1 only: {w0} -> {}, {w1} -> {}", wood(&app, 0), wood(&app, 1));
    // Player 0 can't take it down.
    send_as(&mut app, 0, PlayerCommand::DestroyBuilding { id: farm });
    run(&mut app, 5.0);
    assert_eq!(buildings(&mut app, BuildingKind::Farm).len(), 1, "someone else's farm stays");
    // Player 1's workers build it.
    run(&mut app, 90.0);
    assert!(complete(&mut app, farm), "player 1's workers built their farm");
}

#[test]
fn a_multiplayer_game_saves_and_loads_every_player() {
    let mut app = match_of(2);
    run(&mut app, 0.5);
    let k1 = keeps(&app)[1].clone();
    send_as(&mut app, 1, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(k1.base.x + 8, k1.base.z + 8) });
    run(&mut app, 30.0);
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(vs_game::players::count(&loaded.world), 2);
    assert_eq!(keeps(&loaded), keeps(&app), "both keeps");
    for p in [0, 1] {
        let stock = |a: &App| a.world.resource::<PerPlayer<Stockpile>>()[PlayerId(p)].0.clone();
        assert_eq!(stock(&loaded), stock(&app), "player {p}'s stock");
        let jobs = |a: &App| a.world.resource::<PerPlayer<vs_game::workers::Jobs>>()[PlayerId(p)].board.len();
        assert_eq!(jobs(&loaded), jobs(&app), "player {p}'s jobs");
    }
    let farm = buildings(&mut loaded, BuildingKind::Farm)[0].0;
    assert_eq!(vs_game::players::owner_of(&mut loaded.world, farm), Some(PlayerId(1)), "the farm is still player 1's");
    let workers = |a: &mut App, p: u8| vs_game::players::count_owned::<vs_game::workers::Worker>(&mut a.world, PlayerId(p));
    assert_eq!((workers(&mut loaded, 0), workers(&mut loaded, 1)), (workers(&mut app, 0), workers(&mut app, 1)), "everyone's workers");
    // And it plays on: the farm gets finished.
    run(&mut loaded, 90.0);
    assert!(complete(&mut loaded, farm));
}
