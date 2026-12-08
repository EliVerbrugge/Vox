//! Profiles a server-run match: the server's own [`MatchSim`] (ticks plus the frame for the
//! clients, exactly as a match's thread runs them) under a heavy, scripted load, and reports
//! where the time goes. Run it with `scripts/profile-server.sh` (see there for `perf`).
//!
//! The load, per player: more workers (50 by default) chopping, digging two pits and building a
//! wall by their keep; 12 soldiers who, after a minute, march on the next player's keep; and
//! the waves called early. Options: `--players N` (4), `--workers N` (50 each), `--minutes M`
//! (4), `--threads N` (path search threads; the server's default if not given), `--creative`
//! (no enemy waves).

use std::time::Instant;

use vs_core::glam::{IVec2, Vec3};
use vs_game::commands::{DesignationKind, PlayerCommand};
use vs_game::maps::{GameConfig, MatchMode, WorldSettings};
use vs_game::players::{PerPlayer, PlayerId};
use vs_server::sim::MatchSim;

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

#[derive(Default)]
struct Samples(Vec<f64>);

impl Extend<f64> for Samples {
    fn extend<I: IntoIterator<Item = f64>>(&mut self, it: I) {
        self.0.extend(it);
    }
}

impl Samples {
    fn line(&mut self, label: &str) -> String {
        if self.0.is_empty() {
            return format!("{label}: no samples");
        }
        self.0.sort_by(|a, b| a.total_cmp(b));
        let n = self.0.len();
        let mean = self.0.iter().sum::<f64>() / n as f64;
        let at = |q: f64| self.0[((n as f64 * q) as usize).min(n - 1)];
        format!("{label}: {n} samples, mean {mean:.2} ms, p50 {:.2}, p99 {:.2}, max {:.2} ms", at(0.5), at(0.99), self.0[n - 1])
    }
}

fn main() {
    let players: u8 = arg("--players").and_then(|s| s.parse().ok()).unwrap_or(4);
    let minutes: f64 = arg("--minutes").and_then(|s| s.parse().ok()).unwrap_or(4.0);
    let workers: usize = arg("--workers").and_then(|s| s.parse().ok()).unwrap_or(50);
    let threads = arg("--threads").and_then(|s| s.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)).clamp(1, 8));
    vs_game::navigation::set_path_threads(threads);
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));

    // (`--creative`: no enemy waves.)
    let creative = std::env::args().any(|a| a == "--creative");
    // (`--records`: every player watches the records feed, as JSON.)
    let records = std::env::args().any(|a| a == "--records");
    let config = GameConfig { players, world: WorldSettings::for_players(players), mode: MatchMode::LastKeepStanding, creative, ..Default::default() };
    let t = Instant::now();
    let mut sim = MatchSim::new(&config, vs_net_protocol::TURN_TICKS);
    println!("{players} players, {workers} more workers each, path searches on {threads} threads; {} blocks across: world built in {:.1} s", config.world.half_chunks * 64, t.elapsed().as_secs_f64());

    // The load.
    let keeps: Vec<Vec3> = sim.world().resource::<PerPlayer<vs_game::keep::Keep>>().iter().map(|(_, k)| k.center()).collect();
    let mut first = Vec::new();
    for (i, k) in keeps.iter().enumerate() {
        let p = i as u8;
        let world = sim.world();
        for r in vs_game::resources::ALL.map(|(r, _)| r) {
            vs_game::storage::add_to_keep_of(world, PlayerId(p), r, 2_000);
        }
        for j in 0..workers {
            let at = *k + Vec3::new((j % 10) as f32 * 1.5 - 7.0, 0.0, (j / 10) as f32 * 1.5 + 8.0);
            vs_game::workers::spawn_worker(world, PlayerId(p), at);
        }
        let c = IVec2::new(k.x as i32, k.z as i32);
        let ground = world.resource::<vs_game::navigation::Navigation>().surface_at(c + IVec2::new(14, 0)).map_or(20, |s| s.y);
        first.push((p, 0, PlayerCommand::Designate { kind: DesignationKind::Chop, min: c - IVec2::splat(60), max: c + IVec2::splat(60) }));
        first.push((p, 0, PlayerCommand::DigArea { min: c + IVec2::new(10, -6), max: c + IVec2::new(20, 6), floor: ground - 3 }));
        first.push((p, 0, PlayerCommand::DigArea { min: c + IVec2::new(-24, -6), max: c + IVec2::new(-12, 6), floor: ground - 2 }));
        first.push((p, 0, PlayerCommand::BuildWall { from: c + IVec2::new(-14, 16), to: c + IVec2::new(14, 16), height: 2, material: vs_game::materials::Material::StoneWall }));
        // (Straight out of the keep: no houses needed.)
        for _ in 0..12 {
            vs_game::military::spawn_recruit(world, PlayerId(p));
        }
        first.push((p, 0, PlayerCommand::CallWave));
    }

    let turns = (minutes * 60.0 * 1000.0 / vs_net_protocol::TURN_MS as f64) as u32;
    let march_at = (60.0 * 1000.0 / vs_net_protocol::TURN_MS as f64) as u32;
    let (mut turn_ms, mut tick_ms, mut frame_ms, mut frame_kb) = (Samples::default(), Samples::default(), Samples::default(), Samples::default());
    let (mut records_ms, mut records_kb) = (Samples::default(), Samples::default());
    let mut systems: std::collections::BTreeMap<&'static str, (f64, f64, u32)> = std::collections::BTreeMap::new();
    let wall = Instant::now();
    let _ = vs_core::profile::take();
    for turn in 0..turns {
        let mut cmds = if turn == 0 { std::mem::take(&mut first) } else { Vec::new() };
        if turn == march_at {
            // Every soldier marches on the next player's keep.
            let world = sim.world();
            let mut q = world.query::<(&vs_core::NetId, &vs_game::players::Owner, &vs_game::military::Soldier)>();
            for p in 0..players {
                let units: Vec<vs_core::NetId> = q.iter(world).filter(|(_, o, _)| o.0 == PlayerId(p)).map(|(n, ..)| *n).collect();
                let k = keeps[(p as usize + 1) % keeps.len()];
                cmds.push((p, 0, PlayerCommand::MoveUnits { units, to: IVec2::new(k.x as i32 + 6, k.z as i32) }));
            }
        }
        let t = Instant::now();
        let frames = sim.turn_timed(cmds, &mut tick_ms);
        let ticks_done = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        // (One frame per player, as each sees the game: the size is the biggest's.)
        let biggest = frames.iter().map(|f| f.encode().len()).max().unwrap_or(0);
        let encode = t.elapsed().as_secs_f64() * 1000.0;
        turn_ms.0.push(ticks_done + encode);
        frame_ms.0.push(encode);
        frame_kb.0.push(biggest as f64 / 1024.0);
        if records {
            if turn == 0 {
                for p in 0..players {
                    let _ = sim.full_state(p);
                }
            }
            let t = Instant::now();
            let sizes: Vec<usize> = sim.state_changes().map_or_else(Vec::new, |s| s.iter().map(|s| vs_net_protocol::encode(&vs_net_protocol::ServerMsg::State(Box::new(s.clone()))).len()).collect());
            records_ms.0.push(t.elapsed().as_secs_f64() * 1000.0);
            records_kb.0.push(sizes.iter().copied().max().unwrap_or(0) as f64 / 1024.0);
        }
        for (name, st) in vs_core::profile::take() {
            let e = systems.entry(name).or_default();
            e.0 += st.total_ms;
            e.1 = e.1.max(st.max_ms);
            e.2 += st.count;
        }
        if turn > 0 && turn % (turns / 4).max(1) == 0 {
            println!("  {}", sim.census());
        }
    }
    let game_secs = turns as f64 * vs_net_protocol::TURN_MS as f64 / 1000.0;
    let real = wall.elapsed().as_secs_f64();
    println!("\n{game_secs:.0} s of game in {real:.1} s ({:.0}% of one core's real time budget)", real / game_secs * 100.0);
    println!("{}", turn_ms.line(&format!("turn ({} ticks + the frame; the clock allows {} ms)", vs_net_protocol::TURN_TICKS, vs_net_protocol::TURN_MS)));
    println!("{}", tick_ms.line("tick"));
    println!("{}", frame_ms.line("frame encode"));
    println!("{}", frame_kb.line("frame size").replace(" ms", " KB"));
    if records {
        println!("{}", records_kb.line("records a turn, JSON (biggest player's)").replace(" ms", " KB"));
        println!("{}", records_ms.line("records: encoding them"));
    }
    println!("\nwhere the ticks' time goes (scopes nest: a system's time includes its parts):");
    let mut rows: Vec<_> = systems.into_iter().collect();
    rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    for (name, (total, max, count)) in rows {
        println!("  {name:<28} {:>6.1}% of the time  {:>8.0} ms total  {:>7} times  max {:>6.2} ms", total / (real * 1000.0) * 100.0, total, count, max);
    }
}
