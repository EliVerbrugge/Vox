//! Startup and rendering-side timings. Opt-in benchmarks (they measure, not assert):
//! `cargo tg -- --ignored perf:: --nocapture --test-threads=1`

use std::time::Instant;
#[test]
#[ignore]
fn timing() {
    for (name, world) in [("legacy 256", vs_game::maps::WorldSettings::LEGACY), ("0.5 default (768)", vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() }), ("default (1152)", vs_game::maps::WorldSettings::default())] {
        let cfg = vs_game::maps::GameConfig { world, ..Default::default() };
        let t = Instant::now();
        let p = vs_game::world::WorldPlugin::for_config(&cfg);
        let mut app = vs_core::App::new(30.0);
        app.world.insert_resource(cfg.clone());
        let t0 = Instant::now();
        app.add_plugin(p);
        let worldgen = t0.elapsed();
        drop(app);
        let t1 = Instant::now();
        let mut app = vs_game::build_app_with(&cfg);
        let build = t1.elapsed();
        // Mesh everything: frames until no dirty chunks remain.
        let t2 = Instant::now();
        let mut frames = 0;
        for _ in 0..200 { app.run_frame(1.0/60.0, 0.0); frames += 1; }
        let meshing = t2.elapsed();
        let t3 = Instant::now();
        for _ in 0..300 { app.run_tick(); }
        let ticks = t3.elapsed();
        let t4 = Instant::now();
        for _ in 0..100 { app.run_frame(1.0/60.0, 0.0); }
        let steady = t4.elapsed();
        println!("{name}: worldgen {:?}, full build_app {:?}, first 200 frames (meshing) {:?} ({:?}/frame), tick {:?}, steady frame {:?} (total {:?})",
            worldgen, build, meshing, meshing / frames, ticks / 300, steady / 100, t.elapsed());
    }
}

#[test]
#[ignore]
fn culling_counts() {
    let mut app = vs_game::build_app();
    app.world.resource_mut::<vs_core::Input>().viewport = vs_core::glam::Vec2::new(1280.0, 720.0);
    for _ in 0..80 { app.run_frame(1.0/60.0, 0.0); }
    // Count draws the render queue got in one frame, by taking a snapshot after a frame.
    let before = app.world.resource::<vs_render::RenderQueue>().draw_count();
    app.run_frame(1.0/60.0, 0.0);
    let n = app.world.resource::<vs_render::RenderQueue>().draw_count() - before;
    println!("draws per frame after load: {n}");
}

#[test]
#[ignore]
fn mesher_speed() {
    use vs_mesh::{BinaryGreedyMesher, GreedyMesher, Mesher};
    let app = vs_game::build_app();
    let (world, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let chunks: Vec<_> = world.chunk_positions().map(|cp| vs_voxel_adapters::PaddedChunk::new(world, reg, cp)).collect();
    let mut out = Vec::new();
    for (name, m) in [("greedy", &GreedyMesher as &dyn Mesher), ("binary greedy", &BinaryGreedyMesher)] {
        let t = Instant::now();
        for _ in 0..5 {
            for c in &chunks {
                out.clear();
                m.mesh(c, &mut out);
            }
        }
        let per = t.elapsed() / (5 * chunks.len() as u32);
        println!("{name}: {per:?} per chunk ({} chunks)", chunks.len());
    }
    let t = Instant::now();
    for cp in world.chunk_positions() {
        std::hint::black_box(vs_voxel_adapters::PaddedChunk::new(world, reg, cp));
    }
    println!("PaddedChunk::new: {:?} per chunk", t.elapsed() / chunks.len() as u32);
}

/// Player 0's feeds of the last run (blocks and records), as JSON bytes.
fn feeds_json(m: &mut vs_net_protocol::host::MatchSim) -> usize {
    use vs_net_protocol::{ServerMsg, encode};
    let blocks = m.block_changes().and_then(|b| b.into_iter().next()).filter(|b| !b.is_empty()).map_or(0, |b| encode(&ServerMsg::Blocks(Box::new(b))).len());
    let state = m.state_changes().and_then(|s| s.into_iter().next()).filter(|s| !s.is_empty()).map_or(0, |s| encode(&ServerMsg::State(Box::new(s))).len());
    blocks + state
}

/// What a match spends per tick: the tick itself vs working out a player's feeds (their sight,
/// records and blocks), and the feeds' size, in a busy game and with a huge job order.
#[test]
#[ignore]
fn replication_cost() {
    use crate::support::*;
    use vs_core::glam::IVec2;
    use vs_game::commands::PlayerCommand;
    use vs_net_protocol::host::MatchSim;
    let mut config = vs_game::maps::GameConfig::default();
    config.enemies.first_wave = 40;
    let mut m = MatchSim::from_app(vs_game::build_app_with(&config), 1);
    let _ = (m.full_blocks(0), m.full_state(0));
    let measure = |label: &str, m: &mut MatchSim, ticks: usize| {
        let (mut tick_ms, mut total, mut bytes) = (Vec::new(), std::time::Duration::ZERO, 0usize);
        for _ in 0..ticks {
            let t = Instant::now();
            m.run_timed(Vec::new(), 1, &mut tick_ms);
            total += t.elapsed();
            bytes += feeds_json(m);
        }
        let n = ticks as f64;
        let sim: f64 = tick_ms.iter().sum();
        let app = m.app();
        println!(
            "{label}: tick {:.2} ms, feeds {:.2} ms, {:.2} KB of JSON (per tick, player 0; {} entities, {} jobs)",
            sim / n,
            (total.as_secs_f64() * 1000.0 - sim) / n,
            bytes as f64 / n / 1024.0,
            app.world.query::<&vs_core::NetId>().iter(&app.world).count(),
            p0::<vs_game::workers::Jobs>(&app.world).board.len()
        );
    };
    measure("quiet start", &mut m, 150);
    send(m.app(), PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) });
    send(m.app(), PlayerCommand::CallWave);
    measure("wave of 40 + chopping", &mut m, 600);
    send(m.app(), PlayerCommand::DigArea { min: IVec2::new(-70, -70), max: IVec2::new(-10, -10), floor: 10, steps: true });
    measure("huge dig order", &mut m, 150);
}

/// Starting a game in the browser: the worker captures the world and sends it to the page
/// (encoded), which decodes it and builds its mirror. Size and time of each step.
#[test]
#[ignore]
fn world_handover() {
    use vs_game::replica::{FromSim, WorldSnapshot};
    for (name, world, players) in [
        ("default", vs_game::maps::WorldSettings::default(), 1),
        ("default, 4 players", vs_game::maps::WorldSettings::default(), 4),
        ("half_chunks 12", vs_game::maps::WorldSettings { half_chunks: 12, ..Default::default() }, 1),
    ] {
        let cfg = vs_game::maps::GameConfig { world, players, ..Default::default() };
        let app = vs_game::build_app_with(&cfg);
        let vw = app.world.resource::<vs_voxel::VoxelWorld>();
        let (mut chunks, mut uniform) = (0, 0);
        for cp in vw.chunk_positions() {
            chunks += 1;
            uniform += vw.chunk(cp).unwrap().is_uniform().is_some() as usize;
        }
        let t = Instant::now();
        let msg = FromSim::World(Box::new(WorldSnapshot::capture(&app.world)));
        let capture = t.elapsed();
        let t = Instant::now();
        let bytes = msg.encode();
        let encode = t.elapsed();
        let t = Instant::now();
        let FromSim::World(snapshot) = FromSim::decode(&bytes).unwrap() else { unreachable!() };
        let decode = t.elapsed();
        let t = Instant::now();
        let mut mirror = vs_game::replica::build_mirror(*snapshot);
        let mirror_build = t.elapsed();
        let frames: Vec<_> = (0..3)
            .map(|_| {
                let t = Instant::now();
                mirror.run_frame(1.0 / 60.0, 0.0);
                mirror.world.resource_mut::<vs_render::RenderQueue>().discard_frame();
                t.elapsed()
            })
            .collect();
        println!("{name}: {chunks} chunks ({uniform} uniform), message {:.1} MB; capture {capture:?}, encode {encode:?}, decode {decode:?}, build mirror {mirror_build:?}, its first frames {frames:?}", bytes.len() as f64 / 1e6);
    }
}

/// Building the walking graphs of the default map (each game start, and each mirror).
#[test]
#[ignore]
fn nav_graph_build() {
    use vs_nav::NavGraph;
    let app = vs_game::build_app();
    let (vw, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let b = *app.world.resource::<vs_game::world::WorldBounds>();
    let (min, max) = (b.min_block(), b.max_block());
    let size = vs_core::glam::UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
    let origin = vs_core::glam::IVec2::new(min.x, min.z);
    for _ in 0..3 {
        let t = Instant::now();
        let g = vs_voxel_adapters::VoxelNavGraph::build(vw, reg, origin, size, (min.y, max.y));
        let one = t.elapsed();
        let t = Instant::now();
        let two = vs_voxel_adapters::VoxelNavGraph::build_several(vw, reg, origin, size, (min.y, max.y), &[&[], &[]]);
        println!("one graph {one:?}, two {:?} ({} nodes)", t.elapsed(), two[0].walkers().node_count());
        drop(g);
    }
}

/// What a match sends a player of a scripted session: the world snapshot the worker hands the
/// page, and the feeds (blocks and records, JSON) per second and per turn.
/// `cargo test --release -p vs-game --test game -- --ignored perf::network_sizes --nocapture`
#[test]
#[ignore]
fn network_sizes() {
    use vs_game::commands::CommandQueue;
    let config = vs_game::determinism::check_config();
    let mut sim = vs_game::build_app_with(&config);
    let snapshot = vs_game::replica::FromSim::World(Box::new(vs_game::replica::WorldSnapshot::capture(&sim.world))).encode();
    let save = vs_game::save::to_json(&mut sim.world);
    let mut commands = vs_game::determinism::script(&mut sim);
    commands.reverse();
    let mut m = vs_net_protocol::host::MatchSim::from_app(sim, 1);
    let _ = (m.full_blocks(0), m.full_state(0));
    let (mut bytes, mut turn, mut turns, mut biggest) = (0usize, 0usize, 0usize, 0usize);
    let ticks = 6000u64;
    for t in 1..=ticks {
        while commands.last().is_some_and(|(at, _)| *at == t) {
            let (_, c) = commands.pop().unwrap();
            m.app().world.resource_mut::<CommandQueue>().push(c);
        }
        m.run(Vec::new(), 1);
        turn += feeds_json(&mut m);
        // (A turn is two ticks.)
        if t % 2 == 0 {
            bytes += turn;
            biggest = biggest.max(turn);
            turns += 1;
            turn = 0;
        }
    }
    let secs = ticks as f64 / vs_game::FIXED_HZ as f64;
    println!("world snapshot: {:.0} KB (save game {:.0} KB)", snapshot.len() as f64 / 1024.0, save.len() as f64 / 1024.0);
    println!("feeds: {turns} turns in {secs:.0} s, {:.1} KB/s, {:.0} bytes a turn on average, {:.1} KB biggest", bytes as f64 / secs / 1024.0, bytes as f64 / turns as f64, biggest as f64 / 1024.0);
}

/// Carriers going home along flow fields against a path search each trip: 200 workers chopping
/// and digging all over, timed per tick both ways.
/// `cargo test --release -p vs-game --test game -- --ignored perf::carriers --nocapture --test-threads=1`
#[test]
#[ignore]
fn carriers() {
    use vs_core::glam::IVec2;
    use vs_game::commands::{CommandQueue, DesignationKind, PlayerCommand};
    for fields in [false, true] {
        let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
        // (Off by default: this is how that was decided.)
        app.world.resource_mut::<vs_game::navigation::CarryFields>().enabled = fields;
        for _ in 0..30 {
            app.run_tick();
        }
        // Room for everything they bring (so the trips home are what's measured).
        for mut s in app.world.query::<&mut vs_game::storage::Store>().iter_mut(&mut app.world) {
            s.capacity = 1_000_000;
        }
        let keep = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[vs_game::players::PlayerId(0)].center();
        for i in 0..200 {
            let at = keep + vs_core::glam::Vec3::new((i % 20) as f32 - 10.0, 0.0, (i / 20) as f32 + 8.0);
            vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), at);
        }
        let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(30, 0)).map_or(20, |s| s.y);
        for c in [
            PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-120, -120), max: IVec2::new(120, 120) },
            PlayerCommand::DigArea { min: IVec2::new(24, -8), max: IVec2::new(40, 8), floor: ground - 3, steps: true },
            PlayerCommand::DigArea { min: IVec2::new(-60, 30), max: IVec2::new(-44, 46), floor: ground - 2, steps: true },
        ] {
            app.world.resource_mut::<CommandQueue>().push(c);
        }
        for _ in 0..600 {
            app.run_tick();
        }
        let ticks = 1800;
        let start = std::time::Instant::now();
        let mut worst = std::time::Duration::ZERO;
        for _ in 0..ticks {
            let t = std::time::Instant::now();
            app.run_tick();
            worst = worst.max(t.elapsed());
        }
        let wood = app.world.resource::<vs_game::players::PerPlayer<vs_game::resources::Stockpile>>()[vs_game::players::PlayerId(0)].0.get(vs_game::resources::WOOD);
        let ready = app.world.resource::<vs_game::navigation::CarryFields>().fields();
        println!("fields {fields}: {:.2} ms a tick, worst {:.1} ms; wood {wood}; fields {ready:?}", start.elapsed().as_secs_f64() * 1000.0 / ticks as f64, worst.as_secs_f64() * 1000.0);
    }
}

/// Finding the keeps' start sites for a 4-player match on the default map.
/// `cargo test --release -p vs-game --test game -- --ignored perf::start_sites --nocapture`
#[test]
#[ignore]
fn start_sites() {
    for players in [2u8, 4] {
        let cfg = vs_game::maps::GameConfig { players, ..Default::default() };
        let t = Instant::now();
        let w = vs_game::world::WorldPlugin::for_config(&cfg);
        println!("{players} players: {:?} to set up the world (sites {:?})", t.elapsed(), w.keep_sites);
    }
}

/// The enemies' flow field worked out from scratch on the default map, by phase.
/// `cargo test --release -p vs-game --test game -- --ignored perf::enemy_field_phases --nocapture`
#[test]
#[ignore]
fn enemy_field_phases() {
    let app = vs_game::build_app();
    let start = Instant::now();
    let clock = || start.elapsed().as_secs_f64() * 1000.0;
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let (phases, slices) = nav.time_enemy_field(40_000, &clock);
    println!("{} nodes; {slices} slices of 40k; {phases:?}", nav.graph.node_count());
}

/// The tile graph against the layered one on the default map: building both views, a whole
/// enemy flow field to the keep, and a batch of walking path searches round the keep.
/// `cargo tg -- --ignored perf::tiles_against_layers --nocapture --test-threads=1`
#[test]
#[ignore]
fn tiles_against_layers() {
    use vs_core::glam::{IVec2, UVec2, Vec3};
    use vs_nav::{FlowField, NavGraph, astar};
    use vs_voxel_adapters::{TileNavGraph, VoxelNavGraph};
    let app = vs_game::build_app();
    let (vw, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let door = app.world.resource::<vs_game::world::Blocks>().door;
    let b = *app.world.resource::<vs_game::world::WorldBounds>();
    let (min, max) = (b.min_block(), b.max_block());
    let size = UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
    let origin = IVec2::new(min.x, min.z);
    let keep = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[vs_game::players::PlayerId(0)].clone();
    // Path searches: from beside the keep to points on rings round it, 20 to 140 blocks out.
    let targets: Vec<IVec2> = (0..200).map(|i| {
        let a = i as f32 * 2.399;
        let r = 20.0 + (i % 7) as f32 * 20.0;
        IVec2::new(keep.base.x + (vs_core::dmath::cos(a) * r) as i32, keep.base.z + (vs_core::dmath::sin(a) * r) as i32)
    }).collect();
    let from = IVec2::new(keep.base.x + keep.half + 2, keep.base.z);
    macro_rules! measure {
        ($name:literal, $ty:ty) => {{
            let t = Instant::now();
            let mut gs = <$ty>::build_several(vw, reg, origin, size, (min.y, max.y), &[&[door], &[]]);
            let build = t.elapsed();
            let (dig, walk) = (gs.pop().unwrap(), gs.pop().unwrap());
            let r = keep.half + 1;
            let mut goals: Vec<u32> = (-r..=r).flat_map(|z| (-r..=r).map(move |x| IVec2::new(x, z))).filter(|d| d.x.abs() == r || d.y.abs() == r)
                .filter_map(|d| { let c = IVec2::new(keep.base.x, keep.base.z) + d; dig.surfaces(c).iter().position(|s| (s.y - keep.base.y).abs() <= 1).and_then(|k| dig.node_index(c, k)) }).collect();
            goals.sort_unstable();
            let t = Instant::now();
            let field = FlowField::compute(&dig.diggers(), &goals);
            let field_ms = t.elapsed();
            let reached = field.distance.iter().filter(|d| d.is_finite()).count();
            let view = walk.dry_walkers();
            let start = walk.top(from).unwrap();
            let t = Instant::now();
            let (mut found, mut steps) = (0, 0);
            for &c in &targets {
                let Some(goal) = walk.top(c) else { continue };
                let gp = view.position(goal);
                if let Some(p) = astar(&view, start, &|n| n == goal, &|n| { let d = (view.position(n) - gp).abs(); d.x.max(d.z) + 0.414 * d.x.min(d.z) }, 40_000) {
                    found += 1;
                    steps += p.len();
                }
            }
            let search = t.elapsed();
            let _ = Vec3::ZERO;
            println!("{:>7}: build both {:>6.0} ms, {} nodes; enemy field {:>5.0} ms ({reached} reached); 200 searches {:>5.1} ms ({found} found, {steps} steps)", $name, build.as_secs_f64() * 1000.0, view.node_count(), field_ms.as_secs_f64() * 1000.0, search.as_secs_f64() * 1000.0);
        }};
    }
    for _ in 0..2 {
        measure!("layered", VoxelNavGraph);
        measure!("tiles", TileNavGraph);
    }
}

/// Walking path searches as the game makes them (`Navigation::find_path`), found and failed
/// timed apart: from beside the keep to 300 points on rings round it, 20 to 260 blocks out
/// (those in water, on cliffs or across a river fail, after searching their whole budget).
/// `cargo tg -- --ignored perf::path_searches --nocapture --test-threads=1`
#[test]
#[ignore]
fn path_searches() {
    use vs_core::glam::{IVec2, Vec3};
    use vs_game::navigation::{Goal, Navigation};
    let app = vs_game::build_app();
    let nav = app.world.resource::<Navigation>();
    let keep = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[vs_game::players::PlayerId(0)].clone();
    let from = nav.surface_at(IVec2::new(keep.base.x + keep.half + 2, keep.base.z)).unwrap().as_vec3() + Vec3::new(0.5, 0.0, 0.5);
    let targets: Vec<IVec2> = (0..300)
        .map(|i| {
            let a = i as f32 * 2.399;
            let r = 20.0 + (i % 13) as f32 * 20.0;
            IVec2::new(keep.base.x + (vs_core::dmath::cos(a) * r) as i32, keep.base.z + (vs_core::dmath::sin(a) * r) as i32)
        })
        .collect();
    for round in 0..3 {
        let (mut found, mut failed) = ((0, 0.0, 0), (0, 0.0));
        for &c in &targets {
            let t = Instant::now();
            let p = nav.find_path(from, Goal::Near { column: c, radius: 1, level: None });
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            match p {
                Some(p) => found = (found.0 + 1, found.1 + ms, found.2 + p.len()),
                None => failed = (failed.0 + 1, failed.1 + ms),
            }
        }
        println!(
            "round {round}: {} found in {:.1} ms ({:.2} ms each, {} steps); {} failed in {:.1} ms ({:.2} ms each)",
            found.0,
            found.1,
            found.1 / found.0.max(1) as f64,
            found.2,
            failed.0,
            failed.1,
            failed.1 / failed.0.max(1) as f64
        );
    }
}

/// The browser's horde (`?mode=survival&bench=horde`) as its simulation worker runs it: eight
/// players with 200 workers each, all at work and their waves called, only player 0 watching
/// (records and blocks). The worker's time per tick, the simulation's and the feeds', over the
/// first 90 s.
/// `cargo test --release -p vs-game --test game -- --ignored perf::horde_worker --nocapture --test-threads=1`
#[test]
#[ignore]
fn horde_worker() {
    let map = vs_game::maps::presets().into_iter().next().unwrap().map;
    let mut m = vs_net_protocol::host::MatchSim::from_app(vs_game::build_app_with(&vs_game::bench::horde_config(map)), vs_net_protocol::TURN_TICKS);
    let _ = (m.full_blocks(0), m.full_state(0));
    vs_game::bench::horde(m.app());
    let (mut tick_ms, mut total) = (Vec::new(), 0.0);
    let turns = (90.0 * vs_game::FIXED_HZ / vs_net_protocol::TURN_TICKS as f32) as usize;
    for _ in 0..turns {
        let t = Instant::now();
        m.turn_timed(Vec::new(), &mut tick_ms);
        total += t.elapsed().as_secs_f64() * 1000.0;
        let _ = (m.state_changes(), m.block_changes());
    }
    let (n, sim) = (tick_ms.len() as f64, tick_ms.iter().sum::<f64>());
    println!("horde, the worker: {:.2} ms a tick ({:.2} simulating, {:.2} feeds) over {} ticks", total / n, sim / n, (total - sim) / n, tick_ms.len());
}

/// The page's side of the browser's horde: a mirror fed the feeds (only player 0 watching) and
/// drawing at 60 frames a second, its camera where a game starts. Each frame's time (no GPU),
/// and the costliest frame systems, over 20 s once the game is under way.
/// `cargo test --release -p vs-game --test game -- --ignored perf::horde_page --nocapture --test-threads=1`
#[test]
#[ignore]
fn horde_page() {
    horde_page_with(false);
}

/// The same under fog of war (what drawing the fog costs: `page: draw_fog`).
#[test]
#[ignore]
fn horde_page_fog() {
    horde_page_with(true);
}

fn horde_page_with(fog: bool) {
    use vs_game::replica::{FromSim, WorldSnapshot};
    use vs_net_protocol::{ClientMsg, Feed, ServerMsg};
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));
    let map = vs_game::maps::presets().into_iter().next().unwrap().map;
    let sim = vs_game::build_app_with(&vs_game::maps::GameConfig { fog, ..vs_game::bench::horde_config(map) });
    let FromSim::World(snapshot) = FromSim::decode(&FromSim::World(Box::new(WorldSnapshot::capture(&sim.world))).encode()).unwrap() else { panic!("a world") };
    let mut page = vs_game::replica::build_mirror(*snapshot);
    let mut m = vs_net_protocol::host::LocalMatch::new(sim);
    m.send(ClientMsg::Watch(Feed::Blocks));
    m.send(ClientMsg::Watch(Feed::State));
    vs_game::bench::horde(m.app());
    let (warm, measured) = (40.0 * 60.0, 20.0 * 60.0);
    let mut frame_ms = Vec::new();
    for frame in 0..(warm + measured) as usize {
        // (A tick every other frame: 30 ticks a second.)
        if frame % 2 == 0 {
            m.run(1);
            for msg in m.poll() {
                match msg {
                    ServerMsg::Blocks(b) => vs_game::feed::take_blocks(&mut page.world, &b),
                    ServerMsg::State(s) => vs_game::feed::take_state(&mut page.world, &s),
                    _ => {}
                }
            }
        }
        if frame == warm as usize {
            let _ = vs_core::profile::take();
        }
        let t = Instant::now();
        page.update(1.0 / 60.0);
        if frame >= warm as usize {
            frame_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let n = frame_ms.len() as f64;
    let units = page.world.resource::<vs_game::records::Records>().units().count();
    println!("horde, the page: {:.2} ms a frame (cpu, no GPU), {units} units known", frame_ms.iter().sum::<f64>() / n);
    let mut systems: Vec<_> = vs_core::profile::take().into_iter().filter(|(k, _)| k.starts_with("page: ")).collect();
    systems.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
    for (k, s) in systems.iter().take(12) {
        println!("  {k:<32} {:>6.3} ms a frame (max {:.2})", s.total_ms / n, s.max_ms);
    }
}
