//! The game's state as typed records (`vs_sim::view`): what any client is told.

use std::collections::BTreeMap;

use crate::support::*;
use vs_core::App;
use vs_game::buildings::BuildingKind;
use vs_game::commands::PlayerCommand;
use vs_game::players::PlayerId;
use vs_game::view::{Event, Stage, State, Thing, Viewer};

/// What a client keeps from the records it's told.
#[derive(Default)]
struct Client {
    things: BTreeMap<u32, Thing>,
    player: Option<vs_game::view::Player>,
    orders: Vec<vs_game::view::Order>,
    events: Vec<Event>,
}

impl Client {
    fn apply(&mut self, s: State) {
        if s.full {
            self.things.clear();
        }
        for t in s.spawned.into_iter().chain(s.changed) {
            self.things.insert(t.id(), t);
        }
        for vs_game::view::Moved(id, pos) in s.moved {
            if let Some(t) = self.things.get_mut(&id) {
                t.move_to(pos);
            }
        }
        // (Out of sight: a real client might keep a ghost; this one forgets it.)
        for id in s.gone.into_iter().chain(s.hidden) {
            self.things.remove(&id);
        }
        if let Some(p) = s.player {
            self.player = Some(p);
        }
        if let Some(o) = s.orders {
            self.orders = o;
        }
        self.events.extend(s.events);
    }
}

fn effects(app: &mut App) -> Vec<vs_game::effects::FxEvent> {
    app.world.resource_mut::<vs_game::effects::Effects>().drain_events()
}

/// Runs `secs` in turns of two ticks, telling the client each turn's changes.
fn play(app: &mut App, viewer: &mut Viewer, client: &mut Client, secs: f32) {
    for _ in 0..(secs * vs_game::FIXED_HZ / 2.0) as u32 {
        app.run_tick();
        app.run_tick();
        let fx = effects(app);
        let sight = vs_game::vision::refresh(&mut app.world);
        client.apply(viewer.update(&mut app.world, &fx, sight.as_deref()).remove(0));
    }
}

/// The first record lists the player's workers, their keep, stock and job panel.
#[test]
fn the_full_state_lists_the_player_s_units_keep_stock_and_orders() {
    let mut app = vs_game::build_app();
    let s = vs_game::view::full(&mut app.world, PlayerId(0));
    let workers = s.spawned.iter().filter(|t| matches!(t, Thing::Unit(u) if u.kind == "worker" && u.owner == Some(0))).count();
    assert_eq!(workers, vs_game::maps::StartSettings::default().workers as usize);
    let p = s.player.expect("the player's state");
    assert!(p.keep.id.is_some() && p.keep.level == 1 && !p.keep.fallen, "{:?}", p.keep);
    assert!(!p.stock.is_empty(), "starting goods: {:?}", p.stock);
    let orders = s.orders.expect("the job panel");
    assert!(orders.iter().any(|o| o.permanent && o.label.contains("Harvest")), "{orders:?}");
}

/// A client told only the first record and each turn's changes ends up with exactly what the
/// game is: the worker trained, the house placed, going up and finished, the stock spent.
#[test]
fn a_client_told_only_the_changes_has_what_the_game_has() {
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    let mut viewer = Viewer::new(&mut app.world);
    let mut client = Client::default();
    client.apply(vs_game::view::full(&mut app.world, PlayerId(0)));
    let food = |c: &Client| c.player.as_ref().unwrap().stock.iter().find(|(r, _)| *r == vs_game::actions::Resource::Food).map_or(0, |(_, n)| *n);
    let food_before = food(&client);

    send(&mut app, PlayerCommand::TrainWorker);
    let house = place_somewhere(&mut app, BuildingKind::House, ring(9)).expect("a house beside the keep").0;
    play(&mut app, &mut viewer, &mut client, 1.0);
    assert!(food(&client) < food_before, "training spent food");
    assert!(matches!(client.things.get(&house), Some(Thing::Building(b)) if b.kind == BuildingKind::House), "the house is listed");
    let mut stages = Vec::new();
    for _ in 0..60 {
        play(&mut app, &mut viewer, &mut client, 2.0);
        if let Some(Thing::Building(b)) = client.things.get(&house) {
            stages.push(b.stage);
            if b.stage == Stage::Done {
                break;
            }
        }
    }
    assert!(client.events.contains(&Event::Built { id: house }), "told it was built; stages {stages:?}");
    assert!(stages.iter().any(|s| matches!(s, Stage::Building(_))), "seen going up: {stages:?}");

    let full = vs_game::view::full(&mut app.world, PlayerId(0));
    let now: BTreeMap<u32, Thing> = full.spawned.into_iter().map(|t| (t.id(), t)).collect();
    let differ: Vec<_> = now.keys().chain(client.things.keys()).filter(|id| now.get(id) != client.things.get(id)).collect();
    assert!(differ.is_empty(), "the client's records differ from the game's: {differ:?}");
    assert_eq!(client.player, full.player);
    assert_eq!(Some(client.orders), full.orders);
    let workers = now.values().filter(|t| matches!(t, Thing::Unit(u) if u.kind == "worker")).count();
    assert_eq!(workers, vs_game::maps::StartSettings::default().workers as usize + 1, "and the trained worker");
}

/// Nothing happening, nothing to tell.
#[test]
fn a_quiet_turn_tells_nothing() {
    let mut app = vs_game::build_app();
    hold_off_waves(&mut app);
    run(&mut app, 2.0);
    let mut viewer = Viewer::new(&mut app.world);
    let sight = vs_game::vision::refresh(&mut app.world);
    let s = viewer.update(&mut app.world, &[], sight.as_deref()).remove(0);
    assert!(s.is_empty(), "{s:?}");
}
