//! `vs-server [--port 9000] [--turn-ms 66] [--static dist] [--creative] [--lockstep] [--max-lobbies 32] [--path-threads N]`
//!
//! Players connect, browse or create lobbies, and a lobby's host starts its match; any number
//! run side by side. The host picks how a match is won (last keep standing, or co-op for N
//! waves); the map and enemies are the server's. `--creative`: no enemies. `--static`: also
//! serve the built client from that folder. Matches are simulated on the server (the clients
//! only draw them); `--lockstep`: the clients simulate them in lockstep instead. Open the game with `?mode=mp` (or
//! `?mode=mp&server=wss://HOST/ws` for another server). `--path-threads`: threads a match's path
//! searches are spread over (default: every core but one, at most 8). Profiling a match:
//! `scripts/profile-server.sh`.

use std::path::PathBuf;

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("[{}] {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

#[tokio::main]
async fn main() {
    let _ = log::set_logger(&Logger).map(|_| log::set_max_level(log::LevelFilter::Info));
    let mut args = std::env::args().skip(1);
    let (mut port, mut turn_ms, mut static_dir, mut creative, mut max_lobbies) = (9000u16, vs_net_protocol::TURN_MS, None, false, 32usize);
    let mut lockstep = false;
    // Path searches in parallel: every core but one by default (the hub and the matches' own
    // threads have that), at most 8.
    let mut path_threads = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)).clamp(1, 8);
    while let Some(a) = args.next() {
        if a == "--lockstep" {
            lockstep = true;
            continue;
        }
        if a == "--creative" {
            creative = true;
            continue;
        }
        let value = args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        match a.as_str() {
            "--port" => port = value.parse().expect("--port: a number"),
            "--turn-ms" => turn_ms = value.parse().expect("--turn-ms: a number"),
            "--static" => static_dir = Some(PathBuf::from(value)),
            "--max-lobbies" => max_lobbies = value.parse().expect("--max-lobbies: a number"),
            "--path-threads" => path_threads = value.parse().expect("--path-threads: a number"),
            other => panic!("unknown argument {other} (see the doc comment in main.rs)"),
        }
    }
    vs_sim::navigation::set_path_threads(path_threads);
    // Matches log their load every minute (see `sim::Load`).
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("bind the port");
    log::info!("{} server on port {port}: up to {max_lobbies} lobbies, a turn every {turn_ms} ms, path searches on {path_threads} threads{}", if lockstep { "lockstep" } else { "game" }, if creative { ", creative" } else { "" });
    let config = (&vs_sim::maps::GameConfig { creative, ..Default::default() }).into();
    let mut options = vs_server::Options::new(config);
    (options.turn_ms, options.static_dir, options.max_lobbies, options.lockstep) = (turn_ms, static_dir, max_lobbies, lockstep);
    vs_server::serve(listener, options).await.expect("server");
}
