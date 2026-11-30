//! `vs-server [--port 9000] [--players 2] [--turn-ms 66] [--static dist] [--creative]`
//!
//! `--creative`: a creative game (no enemies).
//!
//! Runs one lockstep room. Open the game with `?mode=mp&server=ws://HOST:PORT/ws` in as many
//! tabs as `--players`; the game starts when they have all joined.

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
    let (mut port, mut players, mut turn_ms, mut static_dir, mut creative) = (9000u16, 2u8, vs_net_protocol::TURN_MS, None, false);
    while let Some(a) = args.next() {
        if a == "--creative" {
            creative = true;
            continue;
        }
        let value = args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        match a.as_str() {
            "--port" => port = value.parse().expect("--port: a number"),
            "--players" => players = value.parse().expect("--players: a number"),
            "--turn-ms" => turn_ms = value.parse().expect("--turn-ms: a number"),
            "--static" => static_dir = Some(PathBuf::from(value)),
            other => panic!("unknown argument {other} (see the doc comment in main.rs)"),
        }
    }
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("bind the port");
    log::info!("lockstep server on port {port}: {players} player(s), a turn every {turn_ms} ms{}", if creative { ", creative" } else { "" });
    let config = (&vs_game::maps::GameConfig { creative, ..Default::default() }).into();
    vs_server::serve(listener, vs_server::Options { players, turn_ms, config, static_dir }).await.expect("server");
}
