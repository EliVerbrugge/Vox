//! Startup and rendering-side timings. Opt-in benchmarks (they measure, not assert):
//! `cargo tg -- --ignored perf:: --nocapture --test-threads=1`

use std::time::Instant;
#[test]
#[ignore]
fn timing() {
    for (name, world) in [("legacy 256", vs_game::maps::WorldSettings::LEGACY), ("default (768)", vs_game::maps::WorldSettings::default())] {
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

/// What the simulation worker spends per tick: the tick itself vs capturing the frame for the
/// page (every entity and replicated resource serialized and compared), in a busy game and with
/// a huge job order.
#[test]
#[ignore]
fn replication_cost() {
    use crate::support::*;
    use vs_core::glam::IVec2;
    use vs_game::commands::PlayerCommand;
    use vs_game::replica::Replicator;
    let mut config = vs_game::maps::GameConfig::default();
    config.enemies.first_wave = 40;
    let mut app = vs_game::build_app_with(&config);
    let mut rep = Replicator::new(&mut app.world);
    let measure = |label: &str, app: &mut vs_core::App, rep: &mut Replicator, ticks: usize| {
        let (mut sim, mut cap, mut bytes) = (std::time::Duration::ZERO, std::time::Duration::ZERO, 0usize);
        for _ in 0..ticks {
            let t = Instant::now();
            app.run_tick();
            sim += t.elapsed();
            let t = Instant::now();
            let f = rep.capture(&mut app.world);
            cap += t.elapsed();
            bytes += f.entities.iter().map(|(_, b)| b.len()).sum::<usize>() + f.resources.iter().map(|(_, b)| b.len()).sum::<usize>();
        }
        let n = ticks as f64;
        println!(
            "{label}: tick {:.2} ms, capture {:.2} ms, frame {:.1} KB (per tick, {} entities, {} jobs)",
            sim.as_secs_f64() * 1000.0 / n,
            cap.as_secs_f64() * 1000.0 / n,
            bytes as f64 / n / 1024.0,
            app.world.query::<&vs_core::NetId>().iter(&app.world).count(),
            app.world.resource::<vs_game::workers::Jobs>().board.len()
        );
    };
    measure("quiet start", &mut app, &mut rep, 150);
    send(&mut app, PlayerCommand::Designate { kind: vs_game::commands::DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) });
    send(&mut app, PlayerCommand::CallWave);
    measure("wave of 40 + chopping", &mut app, &mut rep, 600);
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(-70, -70), max: IVec2::new(-10, -10), floor: 10 });
    measure("huge dig order", &mut app, &mut rep, 150);
}
