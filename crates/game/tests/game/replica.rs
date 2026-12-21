//! A mirror that only applies replicated frames ends up with the simulation's world (the setup
//! used when the simulation runs on a worker thread), and the page's records are the game's. Mirrors are built the way
//! the page builds them: from the simulation's world snapshot, without generating the world.

use vs_core::App;
use vs_game::commands::CommandQueue;
use vs_game::replica::{FromSim, SimCore, ToSim, WorldSnapshot, build_mirror};
use vs_net_protocol::{ClientMsg, Feed, ServerMsg};
use vs_voxel::VoxelWorld;

/// What the single player match said after the last ticks.
fn said(core: &mut SimCore) -> Vec<ServerMsg> {
    core.poll()
}

/// A feed message into the page's mirror, as it gets there: posted by the worker.
fn take(mirror: &mut App, msg: ServerMsg) -> Option<ServerMsg> {
    match msg {
        ServerMsg::Blocks(b) => {
            let FromSim::Blocks(b) = FromSim::decode(&FromSim::Blocks(b).encode()).unwrap() else { panic!("blocks") };
            vs_game::feed::take_blocks(&mut mirror.world, &b);
            None
        }
        ServerMsg::State(s) => {
            let FromSim::State(s) = FromSim::decode(&FromSim::State(s).encode()).unwrap() else { panic!("records") };
            vs_game::feed::take_state(&mut mirror.world, &s);
            None
        }
        m => Some(m),
    }
}

/// Bring the page's mirror up to date with what the match said; what else it said.
fn show(core: &mut SimCore, mirror: &mut App) -> Vec<ServerMsg> {
    said(core).into_iter().filter_map(|m| take(mirror, m)).collect()
}

/// The mirror's world is the simulation's where its player looks (fog of war), and its sight is
/// theirs. (Units, buildings and the player's state reach the page in the records: see the last
/// tests here.)
fn check_same(sim: &mut App, mirror: &mut App, player: usize, when: &str) {
    // Every block either side changed is the same on both (where the player looks now).
    let (sw, mw) = (sim.world.resource::<VoxelWorld>(), mirror.world.resource::<VoxelWorld>());
    let vision = sim.world.resource::<vs_game::vision::Vision>();
    let me = vs_game::players::PlayerId(player as u8);
    let mut changed: Vec<_> = sw.changes().chain(mw.changes()).map(|(p, _)| p).collect();
    changed.retain(|c| vision.sees(me, [c.x, c.z]));
    let differ: Vec<_> = changed.iter().filter(|p| sw.get(**p) != mw.get(**p)).collect();
    assert!(differ.is_empty(), "{when}: {} blocks differ, e.g. {:?}", differ.len(), differ.first());
    if let Some(fog) = mirror.world.get_resource::<vs_game::vision::Fog>() {
        let wrong = (0..fog.depth).flat_map(|z| (0..fog.width).map(move |x| [fog.origin.x + x, fog.origin.y + z])).filter(|&t| fog.state(t) != vision.state(me, t)).count();
        assert_eq!(wrong, 0, "{when}: sight differs on {wrong} tiles");
    }
}

/// The page's side of the handshake: the mirror built from the world the simulation sends.
fn mirror_of(sim: &App) -> App {
    let bytes = FromSim::World(Box::new(WorldSnapshot::capture(&sim.world))).encode();
    let FromSim::World(snapshot) = FromSim::decode(&bytes).unwrap() else { panic!("a world") };
    build_mirror(*snapshot)
}

#[test]
fn a_mirror_fed_the_feeds_matches_the_simulation() {
    let config = vs_game::maps::GameConfig { fog: true, ..vs_game::determinism::check_config() };
    let mut sim = vs_game::build_app_with(&config);
    let mut mirror = mirror_of(&sim);
    let mut commands = vs_game::determinism::script(&mut sim);
    commands.reverse();
    let mut m = vs_net_protocol::host::LocalMatch::new(sim);
    m.send(ClientMsg::Watch(Feed::Blocks));
    m.send(ClientMsg::Watch(Feed::State));
    let mut bytes_sent = 0usize;
    for t in 1..=6000u64 {
        while commands.last().is_some_and(|(at, _)| *at == t) {
            let (_, c) = commands.pop().unwrap();
            m.app().world.resource_mut::<CommandQueue>().push(c);
        }
        m.run(1);
        // The feeds go over a few ticks at a time (as a worker posting messages would).
        if t % 3 == 0 {
            for msg in m.poll() {
                bytes_sent += match &msg {
                    ServerMsg::Blocks(b) => FromSim::Blocks(b.clone()).encode().len(),
                    ServerMsg::State(s) => FromSim::State(s.clone()).encode().len(),
                    _ => 0,
                };
                take(&mut mirror, msg);
            }
            // The mirror draws, previews and fills the HUD as usual.
            mirror.run_frame(1.0 / 60.0, 0.0);
        }
        if t % 1500 == 0 {
            check_same(m.app(), &mut mirror, 0, &format!("tick {t}"));
        }
    }
    let per_sec = bytes_sent as f64 / (6000.0 / vs_game::FIXED_HZ as f64);
    println!("feeds to the page: {:.1} KB/s", per_sec / 1024.0);
    assert!(per_sec < 2.0 * 1024.0 * 1024.0, "the feeds stay cheap ({per_sec:.0} bytes/s)");
}

#[test]
fn a_mirror_of_a_loaded_game_matches_too() {
    let mut first = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut first.world, vs_game::resources::STONE, 80);
    vs_game::determinism::script(&mut first).into_iter().filter(|(t, _)| *t < 200).for_each(|(_, c)| first.world.resource_mut::<CommandQueue>().push(c));
    for _ in 0..1800 {
        first.run_tick();
    }
    let json = vs_game::save::to_json(&mut first.world);
    let mut core = SimCore::default();
    let Some(FromSim::World(snapshot)) = core.handle(ToSim::Load(json)) else { panic!("a world") };
    let mut mirror = build_mirror(*snapshot);
    for _ in 0..900 {
        core.run_ticks(1.0 / 30.0);
        show(&mut core, &mut mirror);
    }
    check_same(core.app().unwrap(), &mut mirror, 0, "after loading");
}

#[test]
fn the_sim_core_runs_a_game_for_a_mirror_through_messages() {
    let config = vs_game::maps::GameConfig::default();
    let mut core = SimCore::default();
    let send = |core: &mut SimCore, m: ToSim| core.handle(ToSim::decode(&m.encode()).unwrap()).map(|r| FromSim::decode(&r.encode()).unwrap());
    let Some(FromSim::World(snapshot)) = send(&mut core, ToSim::Start(config.clone())) else { panic!("the world comes back") };
    let mut mirror = build_mirror(*snapshot);
    let chop = vs_game::actions::Action::Chop { area: vs_game::actions::Rect { min: [-30, -30], max: [30, 30] } };
    send(&mut core, ToSim::Actions(vec![(1, chop)]));
    // 21.6 s of real time in uneven steps, like a worker's timer.
    let mut answers = Vec::new();
    for i in 0..1200 {
        core.run_ticks(if i % 3 == 0 { 0.03 } else { 0.012 });
        let rest = show(&mut core, &mut mirror);
        answers.extend(rest.into_iter().filter_map(|m| if let ServerMsg::Answers(a) = m { Some(a) } else { None }).flatten());
    }
    let tick = core.app().unwrap().world.resource::<vs_core::Time>().tick;
    assert!((640..=650).contains(&tick), "30 ticks a second of real time ({tick})");
    assert_eq!(mirror.world.resource::<vs_core::Time>().tick, tick);
    check_same(core.app().unwrap(), &mut mirror, 0, "sim core");
    // The action was answered, as the server answers.
    assert_eq!(answers.iter().map(|a| a.seq()).collect::<Vec<_>>(), vec![1], "{answers:?}");
    // Paused: no ticks.
    send(&mut core, ToSim::Paused(true));
    assert!(!core.run_ticks(1.0));
    assert!(core.poll().is_empty());
    // A save comes back and loads.
    let Some(FromSim::Saved(json)) = send(&mut core, ToSim::Save) else { panic!("a save") };
    assert!(vs_game::save::load_json(&json).is_ok());
}

#[test]
fn a_mirror_is_built_without_generating_the_world() {
    let sim = vs_game::build_app();
    let snapshot = WorldSnapshot::capture(&sim.world);
    let bytes = FromSim::World(Box::new(snapshot)).encode();
    println!("world snapshot: {:.1} MB", bytes.len() as f64 / 1e6);
    let start = std::time::Instant::now();
    let FromSim::World(snapshot) = FromSim::decode(&bytes).unwrap() else { panic!("a world") };
    let mirror = build_mirror(*snapshot);
    let mirror_secs = start.elapsed().as_secs_f64();
    let start = std::time::Instant::now();
    let _again = vs_game::build_app();
    let full_secs = start.elapsed().as_secs_f64();
    println!("mirror from snapshot {mirror_secs:.2} s, generating a game {full_secs:.2} s");
    // Same world, block for block, around the keep and far out.
    let (a, b) = (sim.world.resource::<VoxelWorld>(), mirror.world.resource::<VoxelWorld>());
    for (x, z) in [(0, 0), (40, -25), (-300, 310), (350, 0)] {
        for y in 0..96 {
            let p = vs_core::glam::IVec3::new(x, y, z);
            assert_eq!(a.get(p), b.get(p), "block at {p}");
        }
    }
    assert!(mirror_secs < full_secs, "building the mirror is cheaper than generating the game");
}

#[test]
fn the_worker_meshes_every_chunk_then_just_the_ones_edits_touch() {
    use vs_core::glam::IVec3;
    use vs_game::replica::{SimCore, ToSim};
    let mut core = SimCore::default();
    let _world = core.handle(ToSim::Start(vs_game::maps::GameConfig::default())).expect("the world for the mirror");
    // The whole world first (no time limit here).
    let all = core.mesh_chunks(|| true);
    assert!(all.len() > 500, "every chunk meshed: {}", all.len());
    assert!(all.iter().any(|(_, v, i)| !v.is_empty() && !i.is_empty()), "with real geometry");
    assert!(core.mesh_chunks(|| true).is_empty(), "nothing left to mesh");
    // An edit: only its chunk (and neighbours whose faces it borders) again.
    {
        let app = core.app().unwrap();
        let surface = app.world.resource::<vs_game::navigation::Navigation>().surface_at(vs_core::glam::IVec2::new(9, 9)).unwrap();
        app.world.resource_mut::<vs_voxel::VoxelWorld>().set(surface - IVec3::Y, vs_voxel::BlockId::AIR);
    }
    let again = core.mesh_chunks(|| true);
    assert!(!again.is_empty() && again.len() <= 4, "just the edited chunk (and touching ones): {}", again.len());
    // The mirror side turns them back into meshes.
    let meshes = vs_game::replica::unpack_meshes(again);
    assert!(meshes.iter().any(|(_, m)| m.as_ref().is_some_and(|m| !m.vertices.is_empty())));
}

/// "Capture state" gives the workers' and jobs' state and a save of the game that loads.
#[test]
fn a_captured_state_holds_the_workers_and_a_save_that_loads() {
    let mut app = vs_game::build_app();
    vs_game::determinism::script(&mut app).into_iter().filter(|(t, _)| *t < 100).for_each(|(_, c)| app.world.resource_mut::<CommandQueue>().push(c));
    for _ in 0..300 {
        app.run_tick();
    }
    let json = vs_game::replica::capture(&mut app.world);
    let v: serde_json::Value = serde_json::from_str(&json).expect("JSON");
    assert!(v["state"]["workers"].as_array().is_some_and(|w| !w.is_empty()), "the workers");
    assert!(v["state"]["players"][0]["orders"].is_array(), "the orders");
    assert!(v["state"]["stalls"].is_array());
    vs_game::save::load_json(&v["save"].to_string()).expect("the save in it loads");
}

/// Single player is a match spoken to through the protocol, as the server's are: plans are
/// answered, and the feeds (records and tiles) can be watched.
#[test]
fn single_player_speaks_the_protocol_feeds_and_plans_included() {
    let mut core = SimCore::default();
    let _world = core.handle(ToSim::Start(vs_game::maps::GameConfig::default())).expect("the world");
    core.send(ClientMsg::Watch(Feed::State));
    core.send(ClientMsg::Watch(Feed::Tiles));
    let chop = vs_game::actions::Action::Chop { area: vs_game::actions::Rect { min: [-30, -30], max: [30, 30] } };
    core.send(ClientMsg::Plan { seq: 4, action: chop.clone() });
    let first = said(&mut core);
    let full = first.iter().find_map(|m| if let ServerMsg::State(s) = m { Some(s) } else { None }).expect("the records, in full");
    assert!(full.full && !full.spawned.is_empty(), "everything first");
    assert!(first.iter().any(|m| matches!(m, ServerMsg::Map(_))), "the map");
    assert!(first.iter().any(|m| matches!(m, ServerMsg::Planned { seq: 4, .. })), "the plan, under its number");
    core.send(ClientMsg::Actions(vec![(9, chop)]));
    let (mut updates, mut tiles, mut answered) = (0, 0, false);
    for _ in 0..600 {
        core.run_ticks(1.0 / 30.0);
        for m in said(&mut core) {
            match m {
                ServerMsg::State(s) => {
                    assert!(!s.full);
                    updates += 1;
                }
                ServerMsg::Tiles(_) => tiles += 1,
                ServerMsg::Answers(a) => answered |= a.iter().any(|a| a.seq() == 9),
                _ => {}
            }
        }
    }
    assert!(answered, "the chop was answered");
    assert!(updates > 10, "the records as they change ({updates})");
    assert!(tiles > 0, "trees felled change tiles ({tiles})");
    // Stop watching: no more records.
    core.send(ClientMsg::Unwatch(Feed::State));
    core.run_ticks(1.0);
    assert!(!said(&mut core).iter().any(|m| matches!(m, ServerMsg::State(_))));
}

/// The page reads the game's records (step 8d): single player watches them from the start,
/// they reach the page through the worker's messages, and what the page holds is what the game
/// tells its player: every thing they know of, their own state, their orders.
#[test]
fn the_page_s_records_are_the_game_s_as_its_player_sees_it() {
    let mut core = SimCore::default();
    let _world = core.handle(ToSim::Start(vs_game::maps::GameConfig::default())).expect("the world");
    let chop = vs_game::actions::Action::Chop { area: vs_game::actions::Rect { min: [-30, -30], max: [30, 30] } };
    core.send(ClientMsg::Actions(vec![(1, chop)]));
    let mut records = vs_game::records::Records::default();
    let mut fulls = 0;
    for _ in 0..900 {
        core.run_ticks(1.0 / 30.0);
        for m in said(&mut core) {
            if let ServerMsg::State(s) = m {
                // (As a server sends it, JSON, and as the worker posts it to the page.)
                let ServerMsg::State(s) = vs_net_protocol::decode::<ServerMsg>(&vs_net_protocol::encode(&ServerMsg::State(s))).unwrap() else { panic!("records") };
                let FromSim::State(s) = FromSim::decode(&FromSim::State(s).encode()).unwrap() else { panic!("records") };
                fulls += usize::from(s.full);
                records.apply(&s);
            }
        }
    }
    assert_eq!(fulls, 1, "watched from the start, in full once");
    let app = core.app().unwrap();
    let now = vs_game::view::full(&mut app.world, vs_game::players::PlayerId(0));
    let things: std::collections::BTreeMap<u32, vs_game::view::Thing> = now.spawned.into_iter().map(|t| (t.id(), t)).collect();
    let (mine, theirs): (Vec<_>, Vec<_>) = records.things.keys().partition(|id| things.contains_key(id));
    assert!(theirs.iter().all(|id| records.ghosts.contains(id)), "anything else the page knows of is a building last seen");
    assert_eq!(mine.len(), things.len());
    assert!(things.iter().all(|(id, t)| records.things.get(id) == Some(t)), "every thing as the game has it");
    assert_eq!(records.player, now.player, "the player's state");
    assert_eq!(Some(records.orders.clone()), now.orders, "their orders");
    // The status line's counts come out as the mirror's would.
    let book = app.world.resource::<vs_game::rules::RuleBook>().clone();
    let c = records.count(&book, 0);
    let workers = vs_game::players::count_owned::<vs_game::workers::Worker>(&mut app.world, vs_game::players::PlayerId(0));
    assert_eq!(c.workers, workers);
    assert!(records.jobs_left() > 0, "the chop's trees are still being felled");
}

/// A unit's record gives its feet, as the protocol says (not its body's middle, which drew
/// every unit half its height up in the air), walking or standing.
#[test]
fn units_records_stand_on_their_feet() {
    let mut app = vs_game::build_app();
    crate::support::send(&mut app, vs_game::commands::PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: vs_core::glam::IVec2::splat(-30), max: vs_core::glam::IVec2::splat(30) });
    crate::support::run(&mut app, 6.0);
    let view = vs_game::view::full(&mut app.world, vs_game::players::PlayerId(0));
    let mut q = app.world.query::<(&vs_core::NetId, &vs_physics::CharacterBody)>();
    let feet: std::collections::BTreeMap<u32, f32> = q.iter(&app.world).map(|(id, b)| (id.0, b.position.y)).collect();
    let mut walking = 0;
    for t in &now_units(&view) {
        let y = feet[&t.id];
        assert!((t.pos[1] - y).abs() < 0.011, "unit {} recorded at {} with its feet at {y}", t.id, t.pos[1]);
        walking += usize::from(t.state != vs_game::view::UnitState::Idle);
    }
    assert!(walking > 0, "some were on the move");
}

fn now_units(view: &vs_game::view::State) -> Vec<vs_game::view::Unit> {
    view.spawned.iter().filter_map(|t| if let vs_game::view::Thing::Unit(u) = t { Some(u.clone()) } else { None }).collect()
}
