//! Frame-time spikes in a busy game: workers chopping and digging, a big wave marching in from
//! the map corners and breaking blocks. Measures (not asserts) every tick and frame, with the
//! time of each ECS system (the `profile` feature turns on bevy's per-system tracing spans):
//! `cargo tg --features profile -- --ignored stutter:: --nocapture --test-threads=1`
//! (`STUTTER_SECONDS=60` for a shorter run).
#![cfg(feature = "profile")]

use std::collections::BTreeMap;

use crate::support::p0;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tracing::span::{Attributes, Id};
use tracing::Subscriber;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;
use vs_core::glam::IVec2;
use vs_game::commands::{CommandQueue, DesignationKind, PlayerCommand};

/// Time spent in each ECS system since the last drain.
static TIMES: Mutex<BTreeMap<String, Duration>> = Mutex::new(BTreeMap::new());

struct SystemTimer;
struct Name(String);
struct Entered(Instant);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for SystemTimer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        if attrs.metadata().name() != "system" {
            return;
        }
        struct V(String);
        impl tracing::field::Visit for V {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "name" {
                    self.0 = format!("{v:?}").trim_matches('"').to_string();
                }
            }
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
                if f.name() == "name" {
                    self.0 = v.to_string();
                }
            }
        }
        let mut v = V(String::new());
        attrs.record(&mut v);
        let short = v.0.rsplit("::").next().unwrap_or(&v.0).to_string();
        ctx.span(id).unwrap().extensions_mut().insert(Name(short));
    }
    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        let s = ctx.span(id).unwrap();
        if s.extensions().get::<Name>().is_some() {
            s.extensions_mut().replace(Entered(Instant::now()));
        }
    }
    fn on_exit(&self, id: &Id, ctx: Context<'_, S>) {
        let s = ctx.span(id).unwrap();
        let ext = s.extensions();
        if let (Some(Name(n)), Some(Entered(t))) = (ext.get::<Name>(), ext.get::<Entered>()) {
            *TIMES.lock().unwrap().entry(n.clone()).or_default() += t.elapsed();
        }
    }
}

fn drain() -> BTreeMap<String, Duration> {
    std::mem::take(&mut *TIMES.lock().unwrap())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[derive(Default)]
struct Stats {
    total: Vec<f64>,
    per_system: BTreeMap<String, Vec<f64>>,
}

impl Stats {
    fn record(&mut self, total: Duration, systems: BTreeMap<String, Duration>) {
        let i = self.total.len();
        self.total.push(ms(total));
        for (n, d) in systems {
            let v = self.per_system.entry(n).or_default();
            v.resize(i, 0.0);
            v.push(ms(d));
        }
    }

    /// `per_second`: samples per simulated second (to say when the worst one happened).
    fn report(&self, label: &str, per_second: usize) {
        let n = self.total.len();
        let summary = |v: &[f64]| {
            let mut s = v.to_vec();
            s.resize(n, 0.0);
            let worst = (0..n).max_by(|&a, &b| s[a].total_cmp(&s[b])).unwrap();
            let over = s.iter().filter(|&&t| t > 16.0).count();
            s.sort_by(f64::total_cmp);
            let mean = s.iter().sum::<f64>() / n as f64;
            (mean, s[n * 99 / 100], s[n * 999 / 1000], s[n - 1], worst as f64 / per_second as f64, over)
        };
        let (mean, p99, p999, max, at, over) = summary(&self.total);
        println!("== {label}: {n} samples, mean {mean:.2} ms, p99 {p99:.2} ms, p99.9 {p999:.2} ms, max {max:.2} ms (at {at:.1} s), {over} over 16 ms");
        let mut rows: Vec<_> = self.per_system.iter().map(|(k, v)| (k, summary(v))).collect();
        rows.sort_by(|a, b| b.1.2.total_cmp(&a.1.2));
        for (k, (mean, p99, p999, max, at, over)) in rows.into_iter().take(8) {
            println!("   {k:<28} mean {mean:7.3}  p99 {p99:7.3}  p99.9 {p999:7.3}  max {max:7.3} (at {at:5.1} s, {over} over 16 ms)");
        }
    }
}

#[test]
#[ignore]
fn busy_game_spikes() {
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(SystemTimer));
    let mut config = vs_game::maps::GameConfig::default();
    config.enemies.first_wave = 40;
    let mut app = vs_game::build_app_with(&config);
    let send = |app: &mut vs_core::App, c| app.world.resource_mut::<CommandQueue>().push(c);

    // Load: mesh the map, let workers spawn.
    for _ in 0..240 {
        app.run_frame(1.0 / 60.0, 0.0);
        app.world.resource_mut::<vs_render::RenderQueue>().discard_frame();
    }
    for _ in 0..30 {
        app.run_tick();
    }
    drain();

    // Food to train 30 more workers, stone for walls.
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::FOOD, 600);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 200);
    for _ in 0..30 {
        send(&mut app, PlayerCommand::TrainWorker);
    }
    let ground = app.world.resource::<vs_game::nav::Navigation>().surface_at(IVec2::new(14, 0)).unwrap().y;
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) });
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-60, 20), max: IVec2::new(0, 80) });
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(10, -6), max: IVec2::new(20, 6), floor: ground - 3 });
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(-24, -6), max: IVec2::new(-12, 6), floor: ground - 2 });
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(-8, 12), to: IVec2::new(8, 12), height: 2, material: vs_game::materials::Material::StoneWall });
    send(&mut app, PlayerCommand::CallWave);

    let (mut ticks, mut frames) = (Stats::default(), Stats::default());
    let seconds = std::env::var("STUTTER_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(180);
    let start = Instant::now();
    for f in 0..seconds * 60 {
        if f % 2 == 0 {
            let t = Instant::now();
            app.run_tick();
            ticks.record(t.elapsed(), drain());
        }
        let t = Instant::now();
        app.run_frame(1.0 / 60.0, 0.0);
        frames.record(t.elapsed(), drain());
        app.world.resource_mut::<vs_render::RenderQueue>().discard_frame();
    }
    let enemies = app.world.query_filtered::<(), bevy_ecs::query::With<vs_game::enemy::Enemy>>().iter(&app.world).count();
    let workers = app.world.query_filtered::<(), bevy_ecs::query::With<vs_game::workers::Worker>>().iter(&app.world).count();
    let jobs = p0::<vs_game::workers::Jobs>(&app.world).board.len();
    println!("{seconds} s simulated in {:?}; {workers} workers, {enemies} enemies alive, {jobs} jobs left", start.elapsed());
    let (repairs, rebuilds) = app.world.resource::<vs_game::nav::Navigation>().enemy_field_stats();
    println!("enemy field: {repairs} repairs, {rebuilds} rebuilds");
    ticks.report("fixed tick", 30);
    frames.report("frame", 60);
}

/// One flow-field rebuild of the default map: in one go, and in per-tick slices as the game
/// runs it (each slice should stay a few ms).
#[test]
#[ignore]
fn flow_field_rebuild_slices() {
    use vs_nav::NavGraph;
    let app = vs_game::build_app();
    let (vw, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let b = *app.world.resource::<vs_game::world::WorldBounds>();
    let (min, max) = (b.min_block(), b.max_block());
    let size = vs_core::glam::UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
    let g = vs_voxel_adapters::VoxelNavGraph::build(vw, reg, IVec2::new(min.x, min.z), size, (min.y, max.y));
    let v = g.diggers();
    let goal = g.top(IVec2::new(0, 10)).unwrap();
    let t = Instant::now();
    vs_nav::FlowField::compute(&v, &[goal]);
    println!("{} nodes: one-shot rebuild {:.1} ms", v.node_count(), ms(t.elapsed()));
    let mut job = vs_nav::FlowFieldJob::new(&v, &[goal]);
    let mut slices = Vec::new();
    loop {
        let t = Instant::now();
        let done = job.step(&v, 40_000);
        slices.push(ms(t.elapsed()));
        if done {
            break;
        }
    }
    let worst = slices.iter().copied().fold(0.0, f64::max);
    println!("{} slices of 40k units: total {:.1} ms, worst {worst:.1} ms", slices.len(), slices.iter().sum::<f64>());
}

/// Huge orders: digging and chopping across the whole map (tens of thousands of jobs) while the
/// usual workers get on with it. Ticks and frames must stay cheap however big the job board.
#[test]
#[ignore]
fn huge_orders() {
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(SystemTimer));
    let mut app = vs_game::build_app();
    for _ in 0..240 {
        app.run_frame(1.0 / 60.0, 0.0);
        app.world.resource_mut::<vs_render::RenderQueue>().discard_frame();
    }
    for _ in 0..30 {
        app.run_tick();
    }
    drain();
    let floor = app.world.resource::<vs_game::nav::Navigation>().surface_at(IVec2::new(40, 40)).unwrap().y - 3;
    let send = |app: &mut vs_core::App, c| app.world.resource_mut::<CommandQueue>().push(c);
    send(&mut app, PlayerCommand::DigArea { min: IVec2::new(-380, -380), max: IVec2::new(380, 380), floor });
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-380, -380), max: IVec2::new(380, 380) });
    let t = Instant::now();
    app.run_tick();
    println!("posting the orders: {:.0} ms, {} jobs", ms(t.elapsed()), p0::<vs_game::workers::Jobs>(&app.world).board.len());
    drain();
    let (mut ticks, mut frames) = (Stats::default(), Stats::default());
    let seconds = std::env::var("STUTTER_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    for f in 0..seconds * 60 {
        if f % 2 == 0 {
            let t = Instant::now();
            app.run_tick();
            ticks.record(t.elapsed(), drain());
        }
        let t = Instant::now();
        app.run_frame(1.0 / 60.0, 0.0);
        frames.record(t.elapsed(), drain());
        app.world.resource_mut::<vs_render::RenderQueue>().discard_frame();
    }
    ticks.report("fixed tick", 30);
    frames.report("frame", 60);
}
