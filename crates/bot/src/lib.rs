//! The headless client (`docs/headless-plan.md`): simulated players who play the game only
//! through the documented protocol, scenarios of what they do and what must come of it, and the
//! runners that play a scenario: [`local`] (the match in this process: tests, profiling) and
//! [`server`] (the real server over WebSockets, at its turn clock).
//!
//! A simulated player's [`View`] holds what the protocol tells it (the start, the records, the
//! tiles, its answers and plans) and nothing else: this crate never depends on `vs-game`, so it
//! can't read the simulation's components. If a scenario can't be written from the protocol,
//! the protocol lacks something.
//!
//! `cargo bot list` lists the scenarios; `cargo bot <scenario>` runs one (see `main.rs`).

pub mod local;
pub mod report;
mod scenario;
pub mod scenarios;
pub mod server;
pub mod tasks;
mod view;

pub use report::Report;
pub use scenario::{Check, Every, Scenario, Script, Task};
pub use view::{At, View, line, tiles_of};

/// Ticks of the simulation (`vs_sim::FIXED_HZ` a second).
pub type Ticks = u64;

pub fn secs(s: f64) -> Ticks {
    (s * vs_sim::FIXED_HZ as f64) as Ticks
}

pub fn mins(m: f64) -> Ticks {
    secs(m * 60.0)
}

/// How to run a scenario.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Its short form (what the tests run).
    pub short: bool,
    /// Instead of the scenario's own length or players.
    pub minutes: Option<f64>,
    pub players: Option<u8>,
    /// Measure the match: per-system timings, frame and record sizes.
    pub profile: bool,
    /// Stop once every expectation is met or failed (the tests).
    pub stop_when_settled: bool,
    /// Say how far it has got (to stderr) along the way.
    pub progress: bool,
    /// Play against a server instead of locally: `Some("")` our own (in this process), else the
    /// server at this URL (`ws://host:port/ws`).
    pub server: Option<String>,
    /// Our own server's turn clock, ms (the tests run it faster than the real 66).
    pub turn_ms: Option<u64>,
    /// Server runner: each client also mirrors the game from the binary frames, as our 3D
    /// client's simulation worker does, to measure it.
    pub mirror: bool,
}

/// Play `scenario`, locally or against a server (see [`Options::server`]).
pub fn run(scenario: &Scenario, options: &Options) -> Result<Report, String> {
    match options.server.as_deref() {
        None => local::run(scenario, options),
        Some("") => server::run(scenario, options, None),
        Some(url) => server::run(scenario, options, Some(url)),
    }
}

/// What one player's run came to, from their view and their script.
fn player_report(v: &View, s: &Script, until: Ticks) -> report::PlayerReport {
    let (steps, expectations) = s.report(until);
    let census = v.records.count(&v.book, v.me);
    let p = v.player();
    report::PlayerReport {
        player: v.me,
        steps,
        expectations,
        workers: census.workers,
        soldiers: census.soldiers,
        enemies_seen: census.enemies,
        jobs_left: v.jobs_left(),
        stock: p.map_or_else(Vec::new, |p| p.stock.iter().map(|(r, n)| (format!("{r:?}"), *n)).collect()),
        over: p.is_some_and(|p| p.over),
        won: p.is_some_and(|p| p.won),
        notes: v.notes.clone(),
    }
}
