//! Fog of war (`vs_sim::vision`): what each player sees, and what the feeds tell them.

use crate::support::*;
use vs_core::App;
use vs_core::glam::{IVec2, Vec3};
use vs_game::players::PlayerId;
use vs_game::view::{Thing, Viewer};
use vs_game::vision::{EXPLORED, UNSEEN, VISIBLE};

/// A single-player game with fog of war.
fn foggy() -> App {
    vs_game::build_app_with(&vs_game::maps::GameConfig { fog: true, ..Default::default() })
}

fn sight(app: &App, p: u8, at: [i32; 2]) -> u8 {
    app.world.resource::<vs_game::vision::Vision>().state(PlayerId(p), at)
}

fn refresh(app: &mut App) -> Option<Vec<Vec<vs_game::vision::Change>>> {
    run(app, 0.4);
    vs_game::vision::refresh(&mut app.world)
}

fn worker(app: &mut App) -> (bevy_ecs::entity::Entity, vs_core::NetId) {
    let mut q = app.world.query_filtered::<(bevy_ecs::entity::Entity, &vs_core::NetId), bevy_ecs::query::With<vs_game::workers::Worker>>();
    q.iter(&app.world).min_by_key(|(_, id)| **id).map(|(e, id)| (e, *id)).unwrap()
}

/// Put a unit somewhere at once (its body and position).
fn teleport(app: &mut App, e: bevy_ecs::entity::Entity, at: IVec2) {
    let y = app.world.resource::<vs_game::navigation::Navigation>().surface_at(at).map_or(30, |p| p.y) as f32;
    let p = Vec3::new(at.x as f32 + 0.5, y, at.y as f32 + 0.5);
    app.world.get_mut::<vs_physics::CharacterBody>(e).unwrap().position = p;
    app.world.get_mut::<vs_core::Position>(e).unwrap().0 = p;
}

/// A player sees round their keep and units, not far off; where a unit has been stays
/// explored once it's gone.
#[test]
fn players_see_round_their_keep_and_units_and_remember_where_they_have_been() {
    let mut app = foggy();
    hold_off_waves(&mut app);
    refresh(&mut app);
    let keep = p0::<vs_game::keep::Keep>(&app.world).base;
    assert_eq!(sight(&app, 0, [keep.x + 10, keep.z]), VISIBLE, "beside the keep");
    assert_eq!(sight(&app, 0, [keep.x + 200, keep.z]), UNSEEN, "far off");
    let (e, _) = worker(&mut app);
    let far = IVec2::new(keep.x + 200, keep.z);
    teleport(&mut app, e, far);
    let changes = refresh(&mut app).expect("worked out again");
    assert_eq!(sight(&app, 0, [far.x, far.y]), VISIBLE, "where the worker is now");
    assert!(changes[0].iter().any(|(at, s)| *at == [far.x, far.y] && *s == VISIBLE), "and the change says so");
    teleport(&mut app, e, IVec2::new(keep.x + 5, keep.z));
    refresh(&mut app);
    assert_eq!(sight(&app, 0, [far.x, far.y]), EXPLORED, "seen before, out of sight now");
}

/// Two rivals (last keep standing, no alliance), waves held off.
fn rivals() -> App {
    let config = vs_game::maps::GameConfig { fog: true, players: 2, mode: vs_game::maps::MatchMode::LastKeepStanding, world: vs_game::maps::WorldSettings::for_players(2), ..Default::default() };
    let mut app = vs_game::build_app_with(&config);
    hold_off_waves(&mut app);
    app
}

/// Player 1's first worker.
fn rival_worker(app: &mut App) -> (bevy_ecs::entity::Entity, vs_core::NetId) {
    let mut q = app.world.query_filtered::<(bevy_ecs::entity::Entity, &vs_core::NetId, &vs_game::players::Owner), bevy_ecs::query::With<vs_game::workers::Worker>>();
    q.iter(&app.world).filter(|(.., o)| o.0 == PlayerId(1)).min_by_key(|(_, id, _)| **id).map(|(e, id, _)| (e, *id)).unwrap()
}

/// The records tell a player only what they see: a rival's worker across the map isn't sent;
/// brought into sight it is; out of sight again it's hidden, not gone.
#[test]
fn the_state_feed_tells_only_what_is_in_sight() {
    let mut app = rivals();
    let keep = p0::<vs_game::keep::Keep>(&app.world).base;
    let (e, id) = rival_worker(&mut app);
    let listed = |s: &vs_game::view::State| s.spawned.iter().chain(&s.changed).any(|t| matches!(t, Thing::Unit(u) if u.id == id.0)) || s.moved.iter().any(|(m, _)| m == id.0);
    let full = vs_game::view::full(&mut app.world, PlayerId(0));
    assert!(!listed(&full), "a rival's worker across the map isn't sent");
    assert!(full.sight.as_ref().is_some_and(|s| !s.runs.is_empty()), "the player's view comes with it");
    let mut viewer = Viewer::new(&mut app.world);
    teleport(&mut app, e, IVec2::new(keep.x + 8, keep.z));
    let sight = refresh(&mut app);
    let s = viewer.update(&mut app.world, &[], sight.as_deref()).remove(0);
    assert!(listed(&s), "in sight: sent");
    let far = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[PlayerId(1)].base;
    teleport(&mut app, e, IVec2::new(far.x + 4, far.z + 4));
    let sight = refresh(&mut app);
    let s = viewer.update(&mut app.world, &[], sight.as_deref()).remove(0);
    assert!(s.hidden.contains(&id.0) && !s.gone.contains(&id.0), "out of sight: hidden, not gone");
}

/// The map a player starts with holds the tiles round their start; the rest is unseen.
#[test]
fn the_first_map_holds_only_what_the_player_has_seen() {
    let mut app = foggy();
    let map = vs_game::tiles::map_for(&mut app.world, PlayerId(0));
    let (seen, all): (usize, usize) = map.regions.iter().fold((0, 0), |(s, a), r| (s + r.tiles().filter(Option::is_some).count(), a + r.tiles().count()));
    assert!(seen > 500 && seen < all / 10, "{seen} of {all} tiles");
}

/// A player whose game is over sees everything.
#[test]
fn the_fallen_see_everything() {
    let mut app = rivals();
    let theirs = vs_game::view::full(&mut app.world, PlayerId(0));
    assert!(!theirs.spawned.iter().any(|t| matches!(t, Thing::Unit(u) if u.owner == Some(1))), "player 1's workers aren't sent to player 0");
    app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::stats::GameStats>>()[PlayerId(0)].over = true;
    refresh(&mut app);
    let keep1 = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[PlayerId(1)].base;
    assert_eq!(sight(&app, 0, [keep1.x, keep1.z]), VISIBLE, "over: the whole map");
    let all = vs_game::view::full(&mut app.world, PlayerId(0));
    assert!(all.spawned.iter().any(|t| matches!(t, Thing::Unit(u) if u.owner == Some(1))));
}

/// Without fog (the default) players see the whole map from the start: rivals too.
#[test]
fn without_fog_everyone_sees_everything() {
    let config = vs_game::maps::GameConfig { fog: false, ..rivals().world.resource::<vs_game::maps::GameConfig>().clone() };
    assert!(!vs_game::maps::GameConfig::default().fog, "off unless asked for");
    let mut app = vs_game::build_app_with(&config);
    hold_off_waves(&mut app);
    let all = vs_game::view::full(&mut app.world, PlayerId(0));
    let runs = &all.sight.as_ref().expect("the player's view comes with it").runs;
    assert!(matches!(runs.as_slice(), [[s, _]] if *s == VISIBLE as u32), "all of it in sight: {} runs", runs.len());
    assert!(all.spawned.iter().any(|t| matches!(t, Thing::Unit(u) if u.owner == Some(1))), "the rival's units are there");
    assert!(refresh(&mut app).is_none(), "and it never changes");
}
