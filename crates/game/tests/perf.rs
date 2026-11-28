//! Startup and rendering-side timings. Opt-in benchmarks (they measure, not assert):
//! `cargo test --release -p vs-game --test perf -- --ignored --nocapture --test-threads=1`

use std::time::Instant;
#[test]
#[ignore]
fn timing() {
    for (name, world) in [("legacy 256", vs_game::maps::WorldSettings::LEGACY), ("new 512", vs_game::maps::WorldSettings::default())] {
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
