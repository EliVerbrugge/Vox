//! A match the server simulates itself (multiplayer): players send orders, the server runs the
//! game and sends everyone the feeds they watch, as they see the game, each turn. Clients only
//! show it, so a slow device just draws, nothing a client does can change anyone else's game,
//! and nobody has to stay in step with anybody.
//!
//! Our client builds the world from the match config (world generation is deterministic, so it
//! needn't be sent: a world snapshot is tens of megabytes) and keeps it up to date with the
//! blocks feed; someone coming back mid-match does the same, the feeds starting with
//! everything as it is.

use vs_sim::commands::Answer;

/// The match itself (shared with single player in the browser, see `vs_net_protocol::host`).
pub use vs_net_protocol::host::{MatchSim, Order};

/// The orders in a turn, counted by kind ("MoveUnits x3, BuildWall"), for the slow-turn log.
fn orders_summary(cmds: &[Order]) -> String {
    let mut kinds: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for (_, _, c) in cmds {
        let name: String = format!("{c:?}").chars().take_while(|c| c.is_alphanumeric()).collect();
        *kinds.entry(name).or_default() += 1;
    }
    kinds.into_iter().map(|(k, n)| if n > 1 { format!("{k} x{n}") } else { k }).collect::<Vec<_>>().join(", ")
}


/// What a match's thread sends back: a turn's feeds (one per player, as each sees the game),
/// the answers to the turn's commands (by player), or what a connection starting a feed needs.
#[derive(Debug)]
pub enum SimOut {
    Answers(Vec<(u8, Answer)>),
    /// The answer to a player's plan request: (player, seq, plan).
    Planned(u8, u32, vs_sim::actions::Plan),
    /// Every block changed that they see, for a connection that started watching the blocks.
    FullBlocks { conn: crate::room::ConnId, blocks: Box<vs_sim::view::Blocks> },
    /// The blocks a turn changed, as each player sees them (in player order).
    Blocks(Vec<vs_sim::view::Blocks>),
    /// The whole map as tiles, for a connection that started watching them.
    Map { conn: crate::room::ConnId, map: vs_sim::tiles::Map },
    /// The tiles a turn changed, as each player sees them (in player order).
    Tiles(Vec<vs_sim::tiles::TileUpdate>),
    /// The whole game as records, for a connection (playing as this player) that started
    /// watching them.
    FullState { conn: crate::room::ConnId, state: Box<vs_sim::view::State> },
    /// What a turn changed, as records: one for each player, in player order.
    State(Vec<vs_sim::view::State>),
}

/// Where a match's thread delivers its output: (lobby code, output).
pub type SimSink = std::sync::Arc<dyn Fn(&str, SimOut) + Send + Sync>;

enum SimIn {
    Turn(Vec<Order>),
    /// A connection (playing as this player) starting to watch the blocks.
    Blocks(crate::room::ConnId, u8),
    Plan(u8, u32, vs_sim::actions::Action),
    Map(crate::room::ConnId, u8),
    State(crate::room::ConnId, u8),
}

/// Turns between a match's load reports in the log (a minute's worth).
const REPORT_EVERY: u32 = (60_000 / vs_net_protocol::TURN_MS) as u32;

/// A turn slower than this (half the turn clock) is logged at once, with what it was made of.
const SLOW_TURN_MS: f64 = vs_net_protocol::TURN_MS as f64 / 2.0;
/// At most this many slow turns are logged a minute (the minute's report counts them all).
const SLOW_TURNS_LOGGED: u32 = 6;

/// A match's load (`vs_core::profile` scopes are per thread, so each match's thread measures
/// its own; path searches on helper threads are recorded into it). Logged: every turn slower
/// than [`SLOW_TURN_MS`] at once (what took the time, the orders that came in, a census), and
/// once a minute a summary (turn times against the clock, the parts that took longest, path
/// searches, a census). To dig further, see `scripts/profile-server.sh`.
#[derive(Default)]
struct Load {
    turns: Vec<f64>,
    parts: std::collections::BTreeMap<&'static str, vs_core::profile::Stat>,
    slow: u32,
    slow_logged: u32,
}

impl Load {
    /// A turn took `ms`, with these orders. Returns a line to log if it was slow.
    fn turn(&mut self, ms: f64, orders: &str, census: impl FnOnce() -> String) -> Option<String> {
        self.turns.push(ms);
        let this = vs_core::profile::take();
        for (name, st) in &this {
            let e = self.parts.entry(name).or_default();
            e.total_ms += st.total_ms;
            e.max_ms = e.max_ms.max(st.max_ms);
            e.count += st.count;
        }
        if ms < SLOW_TURN_MS {
            return None;
        }
        self.slow += 1;
        if self.slow_logged >= SLOW_TURNS_LOGGED {
            return None;
        }
        self.slow_logged += 1;
        let mut this = this;
        this.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
        let top: Vec<String> = this.iter().take(6).map(|(name, s)| format!("{name} {:.1} ms ({}x)", s.total_ms, s.count)).collect();
        Some(format!("slow turn: {ms:.1} ms (clock {} ms): {}; orders: {}; {}", vs_net_protocol::TURN_MS, top.join(", "), if orders.is_empty() { "none" } else { orders }, census()))
    }

    fn report(&mut self, census: impl FnOnce() -> String) -> Option<String> {
        if self.turns.len() < REPORT_EVERY as usize {
            return None;
        }
        let mut t = std::mem::take(&mut self.turns);
        t.sort_by(|a, b| a.total_cmp(b));
        let total: f64 = t.iter().sum();
        let busy = total / (t.len() as f64 * vs_net_protocol::TURN_MS as f64) * 100.0;
        let mut parts: Vec<(&'static str, vs_core::profile::Stat)> = std::mem::take(&mut self.parts).into_iter().collect();
        parts.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
        let top: Vec<String> = parts
            .iter()
            .filter(|(name, _)| !name.starts_with("path search"))
            .take(8)
            .map(|(name, s)| format!("{name} {:.0}% (worst {:.1} ms)", s.total_ms / total.max(1e-9) * 100.0, s.max_ms))
            .collect();
        let stat = |n: &str| parts.iter().find(|(name, _)| *name == n).map(|(_, s)| *s).unwrap_or_default();
        let (searches, failed) = (stat("path search"), stat("path search: failed"));
        let (slow, _) = (std::mem::take(&mut self.slow), std::mem::take(&mut self.slow_logged));
        Some(format!(
            "minute: turns mean {:.1} ms, p99 {:.1}, worst {:.1} (clock {} ms; {busy:.0}% of a core; {slow} slow); top: {}; path searches {} ({:.2} ms each, worst {:.1}), {} failed ({:.1} ms of it); {}",
            total / t.len() as f64,
            t[(t.len() * 99 / 100).min(t.len() - 1)],
            t[t.len() - 1],
            vs_net_protocol::TURN_MS,
            top.join(", "),
            searches.count,
            searches.total_ms / searches.count.max(1) as f64,
            searches.max_ms,
            failed.count,
            failed.total_ms,
            census()
        ))
    }
}

/// A match simulated on a thread of its own (a slow match never holds up the server's clock or
/// the other matches). Dropping the handle ends the thread.
pub struct SimHandle {
    tx: std::sync::mpsc::Sender<SimIn>,
}

impl SimHandle {
    pub fn spawn(code: String, config: vs_sim::maps::GameConfig, turn_ticks: u32, sink: SimSink) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = format!("match {code}");
        let spawned = std::thread::Builder::new().name(name).spawn(move || {
            // (Generating the world takes a moment: turns queue up meanwhile, as they do on
            // the clients, which are generating it too.)
            let mut sim = MatchSim::new(&config, turn_ticks);
            let mut load = Load::default();
            while let Ok(msg) = rx.recv() {
                match msg {
                    SimIn::Turn(cmds) => {
                        let orders = orders_summary(&cmds);
                        let t = std::time::Instant::now();
                        sim.turn(cmds);
                        let ms = t.elapsed().as_secs_f64() * 1000.0;
                        if let Some(line) = load.turn(ms, &orders, || sim.census()) {
                            log::warn!("match {code}: {line}");
                        }
                        if let Some(report) = load.report(|| sim.census()) {
                            log::info!("match {code}: {report}");
                        }
                        // (Blocks first: the records may speak of what they built.)
                        if let Some(blocks) = sim.block_changes() {
                            sink(&code, SimOut::Blocks(blocks));
                        }
                        let answers = sim.answers();
                        if !answers.is_empty() {
                            sink(&code, SimOut::Answers(answers));
                        }
                        if let Some(states) = sim.state_changes() {
                            sink(&code, SimOut::State(states));
                        }
                        if let Some(tiles) = sim.tile_changes() {
                            sink(&code, SimOut::Tiles(tiles));
                        }
                    }
                    SimIn::Plan(player, seq, action) => {
                        let plan = sim.plan(player, &action);
                        sink(&code, SimOut::Planned(player, seq, plan));
                    }
                    SimIn::Map(conn, player) => {
                        let t = std::time::Instant::now();
                        let map = sim.map(player);
                        log::info!("match {code}: tile map for a watcher in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
                        sink(&code, SimOut::Map { conn, map });
                    }
                    SimIn::State(conn, player) => {
                        let state = sim.full_state(player);
                        sink(&code, SimOut::FullState { conn, state: Box::new(state) });
                    }
                    SimIn::Blocks(conn, player) => {
                        let blocks = sim.full_blocks(player);
                        sink(&code, SimOut::FullBlocks { conn, blocks: Box::new(blocks) });
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("couldn't start a match thread: {e}");
        }
        Self { tx }
    }

    /// Run a turn with these orders.
    pub fn turn(&self, cmds: Vec<Order>) {
        let _ = self.tx.send(SimIn::Turn(cmds));
    }

    /// What would this action of `player`'s do now (answered with [`SimOut::Planned`]).
    pub fn plan(&self, player: u8, seq: u32, action: vs_sim::actions::Action) {
        let _ = self.tx.send(SimIn::Plan(player, seq, action));
    }

    /// This connection (playing as `player`) starts watching the tiles: the map as they know
    /// it (answered with [`SimOut::Map`]).
    pub fn map(&self, conn: crate::room::ConnId, player: u8) {
        let _ = self.tx.send(SimIn::Map(conn, player));
    }

    /// This connection (playing as `player`) starts watching the records: everything (answered
    /// with [`SimOut::FullState`]).
    pub fn state(&self, conn: crate::room::ConnId, player: u8) {
        let _ = self.tx.send(SimIn::State(conn, player));
    }

    /// This connection (playing as `player`) starts watching the blocks: every block changed
    /// that they see (answered with [`SimOut::FullBlocks`]).
    pub fn blocks(&self, conn: crate::room::ConnId, player: u8) {
        let _ = self.tx.send(SimIn::Blocks(conn, player));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vs_core::App;
    use vs_sim::commands::PlayerCommand;
    use vs_sim::players::PlayerId as Player;

    #[test]
    fn a_match_logs_slow_turns_at_once_and_its_load_once_a_minute() {
        let mut load = Load::default();
        let census = || "census".to_string();
        for i in 0..REPORT_EVERY - 1 {
            let slow = load.turn(if i == 7 { 40.0 } else { 2.0 }, "MoveUnits x2", census);
            assert_eq!(slow.is_some(), i == 7, "only the slow turn is logged at once: {slow:?}");
            if let Some(line) = slow {
                assert!(line.contains("40.0 ms") && line.contains("MoveUnits x2") && line.contains("census"), "{line}");
            }
            assert!(load.report(census).is_none(), "not before a minute's turns");
        }
        let _ = load.turn(2.0, "", census);
        let r = load.report(census).expect("a minute's worth");
        assert!(r.contains("worst 40.0") && r.contains("mean 2.0") && r.contains("1 slow") && r.contains("census"), "{r}");
        assert!(load.report(census).is_none(), "and then another minute");
    }

    fn config() -> vs_sim::maps::GameConfig {
        vs_sim::maps::GameConfig {
            players: 2,
            fog: true,
            // (Rivals: in survival and co-op everyone shares sight.)
            mode: vs_sim::maps::MatchMode::LastKeepStanding,
            world: vs_sim::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() },
            ..Default::default()
        }
    }

    /// The client shows player `p`'s world as they see it of the server's game: the blocks where
    /// they look, their sight.
    fn same(server: &mut MatchSim, client: &mut App, p: u8, when: &str) {
        // Every block either side changed is the same on both, where the player looks now.
        let w = server.world();
        let mut changed: Vec<_> = w.resource::<vs_voxel::VoxelWorld>().changes().map(|(p, _)| p).collect();
        changed.extend(client.world.resource::<vs_voxel::VoxelWorld>().changes().map(|(p, _)| p));
        let vision = w.resource::<vs_sim::vision::Vision>();
        changed.retain(|c| vision.sees(Player(p), [c.x, c.z]));
        let blocks = |w: &bevy_ecs::world::World, ps: &[vs_core::glam::IVec3]| ps.iter().map(|p| w.resource::<vs_voxel::VoxelWorld>().get(*p)).collect::<Vec<_>>();
        assert_eq!(blocks(server.world(), &changed), blocks(&client.world, &changed), "{when}: blocks differ");
        // Their sight: the server's, tile for tile.
        let fog = client.world.resource::<vs_sim::vision::Fog>().clone();
        let vision = server.world().resource::<vs_sim::vision::Vision>();
        let wrong = (0..fog.depth).flat_map(|z| (0..fog.width).map(move |x| [fog.origin.x + x, fog.origin.y + z])).filter(|&t| fog.state(t) != vision.state(Player(p), t)).count();
        assert_eq!(wrong, 0, "{when}: sight differs on {wrong} tiles");
    }

    /// A feed message as it crosses the wire (JSON), into a client's app.
    fn tell(client: &mut App, msg: vs_net_protocol::ServerMsg) {
        let msg: vs_net_protocol::ServerMsg = vs_net_protocol::decode(&vs_net_protocol::encode(&msg)).unwrap();
        match msg {
            vs_net_protocol::ServerMsg::Blocks(b) => vs_game::feed::take_blocks(&mut client.world, &b),
            vs_net_protocol::ServerMsg::State(s) => vs_game::feed::take_state(&mut client.world, &s),
            _ => unreachable!(),
        }
    }

    /// A client watching the blocks and records as player `p`, starting now: the world built
    /// from the config, then the feeds' first messages.
    fn watching(server: &mut MatchSim, config: &vs_sim::maps::GameConfig, p: u8) -> App {
        let mut app = vs_game::build_app_as(config, Player(p));
        let blocks = server.full_blocks(p);
        tell(&mut app, vs_net_protocol::ServerMsg::Blocks(Box::new(blocks)));
        let state = server.full_state(p);
        tell(&mut app, vs_net_protocol::ServerMsg::State(Box::new(state)));
        app
    }

    /// Two players' orders go to the server; one client watches from the start, another joins
    /// halfway (both build the world from the config). Each ends up with the world their player
    /// sees of the server's game, from the blocks and records feeds alone, and nothing of what
    /// they don't see.
    #[test]
    fn clients_fed_only_the_feeds_show_the_server_s_game() {
        let config = config();
        let mut server = MatchSim::new(&config, 2);
        let mut ann = watching(&mut server, &config, 0);
        let mut bea: Option<App> = None;
        let ground = |s: &mut MatchSim, x: i32, z: i32| s.world().resource::<vs_sim::navigation::Navigation>().surface_at(vs_core::glam::IVec2::new(x, z)).map_or(20, |p| p.y);
        for turn in 0..600u32 {
            let mut cmds = Vec::new();
            if turn == 5 {
                // A small pit beside Ann's keep.
                let c = server.world().resource::<vs_sim::players::PerPlayer<vs_sim::keep::Keep>>()[Player(0)].center();
                let at = vs_core::glam::IVec2::new(c.x as i32 + 10, c.z as i32);
                let g = ground(&mut server, at.x, at.y);
                cmds.push((0, 0, PlayerCommand::TrainWorker));
                cmds.push((0, 0, PlayerCommand::DigArea { min: at - vs_core::glam::IVec2::splat(2), max: at + vs_core::glam::IVec2::splat(2), floor: g - 2, steps: true }));
                cmds.push((1, 0, PlayerCommand::TrainWorker));
            }
            if turn == 300 {
                // Bea joins: the world from the config, then everything as it is.
                bea = Some(watching(&mut server, &config, 1));
            }
            server.turn(cmds);
            let blocks = server.block_changes().unwrap_or_default();
            let states = server.state_changes().unwrap_or_default();
            for (p, app) in [(0, Some(&mut ann)), (1, bea.as_mut())] {
                let Some(app) = app else { continue };
                if let Some(b) = blocks.get(p).filter(|b| !b.is_empty()) {
                    tell(app, vs_net_protocol::ServerMsg::Blocks(Box::new(b.clone())));
                }
                if let Some(s) = states.get(p).filter(|s| !s.is_empty()) {
                    tell(app, vs_net_protocol::ServerMsg::State(Box::new(s.clone())));
                }
            }
            if turn == 299 || turn == 599 {
                same(&mut server, &mut ann, 0, &format!("Ann at turn {turn}"));
            }
        }
        let bea = bea.as_mut().unwrap();
        same(&mut server, bea, 1, "Bea, who joined halfway");
        // Fog hid things: none of Ann's are in Bea's records, though the server has them.
        let owned = |w: &mut bevy_ecs::world::World, p: u8| w.query::<&vs_sim::players::Owner>().iter(w).filter(|o| o.0 == Player(p)).count();
        let anns = bea.world.resource::<vs_game::records::Records>().units().filter(|u| u.owner == Some(0)).count();
        assert!(owned(server.world(), 0) > 0 && anns == 0, "Ann's things are out of Bea's sight");
        assert!(bea.world.resource::<vs_game::records::Records>().player.as_ref().is_some_and(|p| p.player == 1));
        assert!(server.tick() >= 1200);
        // (Something happened worth mirroring: the dig changed blocks, the workers were trained.)
        let dug = server.world().resource::<vs_voxel::VoxelWorld>().changes().count();
        let workers = server.world().query::<&vs_sim::workers::Worker>().iter(server.world()).count();
        assert!(dug > 10 && workers >= 14, "{dug} blocks dug, {workers} workers");
    }
}
