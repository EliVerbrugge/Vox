//! A match the server simulates itself (multiplayer): players send orders, the server runs the
//! game and sends everyone a [`Frame`] of what changed each turn. Clients only mirror it, so a
//! slow device just draws, nothing a client does can change anyone else's game, and nobody has
//! to stay in step with anybody.
//!
//! Clients start from the match config (world generation is deterministic, so they build the
//! same world without it being sent: a world snapshot is tens of megabytes, a save a few KB);
//! someone joining mid-match gets a save of the game as it is plus [`MatchSim::join`]'s full
//! frame, and the frames after it apply on top.

use vs_core::App;
use vs_sim::commands::{Answer, CommandAnswers, CommandQueue, PlayerCommand};
use vs_sim::players::PlayerId as Player;
use vs_sim::replica::{Frame, Replicator};

/// The orders in a turn, counted by kind ("MoveUnits x3, BuildWall"), for the slow-turn log.
fn orders_summary(cmds: &[Order]) -> String {
    let mut kinds: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for (_, _, c) in cmds {
        let name: String = format!("{c:?}").chars().take_while(|c| c.is_alphanumeric()).collect();
        *kinds.entry(name).or_default() += 1;
    }
    kinds.into_iter().map(|(k, n)| if n > 1 { format!("{k} x{n}") } else { k }).collect::<Vec<_>>().join(", ")
}

/// A player's command: the player, its sequence number (0: no answer wanted), the command.
pub type Order = (u8, u32, PlayerCommand);

/// What a match's thread sends back: a turn's frame for everyone, the answers to the turn's
/// commands (by player), or what someone joining needs (a save and a full frame).
#[derive(Debug)]
pub enum SimOut {
    Frame(Vec<u8>),
    Answers(Vec<(u8, Answer)>),
    /// The answer to a player's plan request: (player, seq, plan).
    Planned(u8, u32, vs_sim::actions::Plan),
    Joined { conn: crate::room::ConnId, save: String, full: Vec<u8> },
    /// The whole map as tiles, for a connection that started watching them.
    Map { conn: crate::room::ConnId, map: vs_sim::tiles::Map },
    /// The tiles a turn changed, as each player sees them (in player order).
    Tiles(Vec<vs_sim::tiles::TileChanges>),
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
    Join(crate::room::ConnId),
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
/// searches, frame sizes, a census). To dig further, see `scripts/profile-server.sh`.
#[derive(Default)]
struct Load {
    turns: Vec<f64>,
    frames_kb: Vec<f64>,
    parts: std::collections::BTreeMap<&'static str, vs_core::profile::Stat>,
    slow: u32,
    slow_logged: u32,
}

impl Load {
    /// A turn took `ms` (its frame `kb`), with these orders. Returns a line to log if it was slow.
    fn turn(&mut self, ms: f64, kb: f64, orders: &str, census: impl FnOnce() -> String) -> Option<String> {
        self.turns.push(ms);
        self.frames_kb.push(kb);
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
        let kb = std::mem::take(&mut self.frames_kb);
        let kb_max = kb.iter().copied().fold(0.0, f64::max);
        let (slow, _) = (std::mem::take(&mut self.slow), std::mem::take(&mut self.slow_logged));
        Some(format!(
            "minute: turns mean {:.1} ms, p99 {:.1}, worst {:.1} (clock {} ms; {busy:.0}% of a core; {slow} slow); top: {}; path searches {} ({:.2} ms each, worst {:.1}), {} failed ({:.1} ms of it); frames {:.1} KB, biggest {:.0} KB; {}",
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
            kb.iter().sum::<f64>() / kb.len().max(1) as f64,
            kb_max,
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
                        let frame = sim.turn(cmds);
                        let bytes = frame.encode();
                        let ms = t.elapsed().as_secs_f64() * 1000.0;
                        if let Some(line) = load.turn(ms, bytes.len() as f64 / 1024.0, &orders, || sim.census()) {
                            log::warn!("match {code}: {line}");
                        }
                        if let Some(report) = load.report(|| sim.census()) {
                            log::info!("match {code}: {report}");
                        }
                        sink(&code, SimOut::Frame(bytes));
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
                    SimIn::Join(conn) => {
                        let (save, full) = sim.join();
                        sink(&code, SimOut::Joined { conn, save, full: full.encode() });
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

    /// Someone is joining on this connection: the save and full frame they need.
    pub fn join(&self, conn: crate::room::ConnId) {
        let _ = self.tx.send(SimIn::Join(conn));
    }
}

pub struct MatchSim {
    app: App,
    replicator: Replicator,
    turn_ticks: u32,
    players: usize,
    /// Since someone first watched the records: what they were last told.
    viewer: Option<vs_sim::view::Viewer>,
    /// The last turn's changes as records (one per player), not yet taken.
    states: Option<Vec<vs_sim::view::State>>,
    /// Someone has watched the tiles (from then on each turn's changes are worked out).
    tiles_watched: bool,
    /// The last turn's tile changes, as each player sees them (not yet taken).
    tiles: Option<Vec<vs_sim::tiles::TileChanges>>,
}

impl MatchSim {
    /// The match `config` describes, as every client builds it.
    pub fn new(config: &vs_sim::maps::GameConfig, turn_ticks: u32) -> Self {
        let mut app = vs_sim::build_app_with(config);
        let replicator = Replicator::new(&mut app.world);
        Self { app, replicator, turn_ticks: turn_ticks.max(1), players: vs_sim::players::count_in(config), viewer: None, states: None, tiles_watched: false, tiles: None }
    }

    /// One turn: these orders (each for the player who sent it), then the turn's ticks. What
    /// changed, for everyone.
    pub fn turn(&mut self, cmds: Vec<Order>) -> Frame {
        self.queue(cmds);
        for _ in 0..self.turn_ticks {
            self.app.run_tick();
        }
        self.capture()
    }

    /// The turn's frame, and its changes as records if anyone watches them.
    fn capture(&mut self) -> Frame {
        let frame = self.replicator.capture(&mut self.app.world);
        // Each player's sight, once anyone watches a feed (the same changes for both).
        let sight = if self.viewer.is_some() || self.tiles_watched { vs_sim::vision::refresh(&mut self.app.world) } else { None };
        if let Some(v) = &mut self.viewer {
            let _scope = vs_core::profile::scope("state records");
            self.states = Some(v.update(&mut self.app.world, &frame.effects, sight.as_deref()));
        }
        if self.tiles_watched {
            let world = &mut self.app.world;
            let all = vs_sim::tiles::take_changes(world);
            let per: Vec<vs_sim::tiles::TileChanges> =
                (0..self.players).map(|p| vs_sim::tiles::changes_for(world, &all, Player(p as u8), sight.as_ref().and_then(|s| s.get(p)).map(|v| v.as_slice()))).collect();
            self.tiles = per.iter().any(|t| !t.tiles.is_empty()).then_some(per);
        }
        frame
    }

    /// Everything as records, for `player` starting to watch them (the records of every turn
    /// after this one follow).
    pub fn full_state(&mut self, player: u8) -> vs_sim::view::State {
        if self.viewer.is_none() {
            self.viewer = Some(vs_sim::view::Viewer::new(&mut self.app.world));
        }
        vs_sim::view::full(&mut self.app.world, Player(player.min(self.players.saturating_sub(1) as u8)))
    }

    /// The last turn's changes as records, one per player (`None` if nobody watches, or nothing
    /// changed for anyone).
    pub fn state_changes(&mut self) -> Option<Vec<vs_sim::view::State>> {
        self.states.take().filter(|s| s.iter().any(|s| !s.is_empty()))
    }

    /// [`MatchSim::turn`], adding each tick's time (ms) to `ticks` (profiling).
    pub fn turn_timed(&mut self, cmds: Vec<Order>, ticks: &mut impl Extend<f64>) -> Frame {
        self.queue(cmds);
        for _ in 0..self.turn_ticks {
            let t = std::time::Instant::now();
            self.app.run_tick();
            ticks.extend([t.elapsed().as_secs_f64() * 1000.0]);
        }
        let _scope = vs_core::profile::scope("frame capture");
        self.capture()
    }

    /// Queue orders for the next tick, each for the player who sent it (a number past the
    /// match's players would be a server bug: ignored).
    fn queue(&mut self, cmds: Vec<Order>) {
        let mut queue = self.app.world.resource_mut::<CommandQueue>();
        for (p, seq, c) in cmds {
            if (p as usize) < self.players {
                queue.push_seq(Player(p), seq, c);
            }
        }
    }

    /// What `action` would do for `player` now (see `vs_sim::actions::plan`).
    pub fn plan(&mut self, player: u8, action: &vs_sim::actions::Action) -> vs_sim::actions::Plan {
        if player as usize >= self.players {
            return vs_sim::actions::Plan::default();
        }
        vs_sim::actions::plan(&mut self.app.world, Player(player), action)
    }

    /// The answers to the commands run since the last call, by player.
    pub fn answers(&mut self) -> Vec<(u8, Answer)> {
        self.app.world.resource_mut::<CommandAnswers>().take().into_iter().map(|(p, a)| (p.0, a)).collect()
    }

    /// The map as tiles, as `player` knows it (fog of war; built the first time someone asks,
    /// kept up to date from then on).
    pub fn map(&mut self, player: u8) -> vs_sim::tiles::Map {
        self.tiles_watched = true;
        vs_sim::tiles::map_for(&mut self.app.world, Player(player.min(self.players.saturating_sub(1) as u8)))
    }

    /// The last turn's tile changes, as each player sees them (`None`: nobody watches, or
    /// nothing changed).
    pub fn tile_changes(&mut self) -> Option<Vec<vs_sim::tiles::TileChanges>> {
        self.tiles.take()
    }

    /// For someone joining now: a save of the game and a frame listing everything, then the
    /// frames of the turns after this one.
    pub fn join(&mut self) -> (String, Frame) {
        (vs_sim::save::to_json(&mut self.app.world), Replicator::full_frame(&mut self.app.world))
    }

    /// Who has what (for the load logs): per player their workers (idle ones), soldiers and
    /// jobs waiting; the enemies; and the enemy field's repairs and rebuilds so far.
    pub fn census(&mut self) -> String {
        use vs_sim::players::Owner;
        let world = &mut self.app.world;
        let mut per = vec![(0u32, 0u32, 0u32); self.players.max(1)];
        let mut q = world.query::<(&vs_sim::workers::Worker, &Owner)>();
        for (w, o) in q.iter(world) {
            if let Some(p) = per.get_mut(o.0.index()) {
                p.0 += 1;
                p.1 += u32::from(w.task == vs_sim::workers::Task::Idle);
            }
        }
        let mut q = world.query::<(&vs_sim::military::Soldier, &Owner)>();
        for (_, o) in q.iter(world) {
            if let Some(p) = per.get_mut(o.0.index()) {
                p.2 += 1;
            }
        }
        let enemies = world.query_filtered::<(), bevy_ecs::query::With<vs_sim::enemy::Enemy>>().iter(world).count();
        let jobs = world.resource::<vs_sim::players::PerPlayer<vs_sim::workers::Jobs>>();
        let players: Vec<String> = per
            .iter()
            .enumerate()
            .map(|(i, (w, idle, s))| format!("p{i} {w} workers ({idle} idle), {s} soldiers, {} jobs", jobs.0.get(i).map_or(0, |j| j.board.len())))
            .collect();
        let (repairs, rebuilds) = world.resource::<vs_sim::navigation::Navigation>().enemy_field_stats();
        format!("tick {}: {}; {enemies} enemies; enemy field {repairs} repairs, {rebuilds} rebuilds", self.tick(), players.join("; "))
    }

    pub fn tick(&self) -> u64 {
        self.app.world.resource::<vs_core::Time>().tick
    }

    pub fn world(&mut self) -> &mut bevy_ecs::world::World {
        &mut self.app.world
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vs_sim::replica::{Mirror, fingerprint};

    #[test]
    fn a_match_logs_slow_turns_at_once_and_its_load_once_a_minute() {
        let mut load = Load::default();
        let census = || "census".to_string();
        for i in 0..REPORT_EVERY - 1 {
            let slow = load.turn(if i == 7 { 40.0 } else { 2.0 }, 3.0, "MoveUnits x2", census);
            assert_eq!(slow.is_some(), i == 7, "only the slow turn is logged at once: {slow:?}");
            if let Some(line) = slow {
                assert!(line.contains("40.0 ms") && line.contains("MoveUnits x2") && line.contains("census"), "{line}");
            }
            assert!(load.report(census).is_none(), "not before a minute's turns");
        }
        let _ = load.turn(2.0, 3.0, "", census);
        let r = load.report(census).expect("a minute's worth");
        assert!(r.contains("worst 40.0") && r.contains("mean 2.0") && r.contains("1 slow") && r.contains("census"), "{r}");
        assert!(load.report(census).is_none(), "and then another minute");
    }

    fn config() -> vs_sim::maps::GameConfig {
        vs_sim::maps::GameConfig {
            players: 2,
            world: vs_sim::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() },
            ..Default::default()
        }
    }

    fn same(server: &mut MatchSim, client: &mut App, when: &str) {
        let (a, b) = (fingerprint(server.world()), fingerprint(&mut client.world));
        let differ: Vec<_> = a.0.keys().chain(b.0.keys()).filter(|k| a.0.get(k) != b.0.get(k)).collect();
        assert!(differ.is_empty(), "{when}: entities differ: {differ:?}");
        assert_eq!(a.1, b.1, "{when}: resources differ");
        // Every block either side changed is the same on both.
        let blocks = |w: &bevy_ecs::world::World, ps: &[vs_core::glam::IVec3]| ps.iter().map(|p| w.resource::<vs_voxel::VoxelWorld>().get(*p)).collect::<Vec<_>>();
        let mut changed: Vec<_> = server.world().resource::<vs_voxel::VoxelWorld>().changes().map(|(p, _)| p).collect();
        changed.extend(client.world.resource::<vs_voxel::VoxelWorld>().changes().map(|(p, _)| p));
        assert_eq!(blocks(server.world(), &changed), blocks(&client.world, &changed), "{when}: blocks differ");
    }

    /// Two players' orders go to the server; one client mirrors from the start (built from the
    /// config), another joins halfway (from a save and a full frame). Both end up showing
    /// exactly what the server has, from frames alone.
    #[test]
    fn clients_fed_only_frames_show_the_server_s_game() {
        let config = config();
        let mut server = MatchSim::new(&config, 2);
        let mut ann = vs_game::build_app_as(&config, Player(0));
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
                cmds.push((0, 0, PlayerCommand::DigArea { min: at - vs_core::glam::IVec2::splat(2), max: at + vs_core::glam::IVec2::splat(2), floor: g - 2 }));
                cmds.push((1, 0, PlayerCommand::TrainWorker));
            }
            if turn == 300 {
                // Bea joins: the game as a save, then everything as it is.
                let (save, full) = server.join();
                let mut app = vs_game::save::load_json(&save).expect("the save loads");
                vs_sim::players::set_local(&mut app.world, Player(1));
                Mirror::apply(&mut app.world, &Frame::decode(&full.encode()).unwrap()).unwrap();
                bea = Some(app);
            }
            let bytes = server.turn(cmds).encode();
            let frame = Frame::decode(&bytes).unwrap();
            Mirror::apply(&mut ann.world, &frame).unwrap();
            if let Some(b) = bea.as_mut() {
                Mirror::apply(&mut b.world, &frame).unwrap();
            }
            if turn == 299 || turn == 599 {
                same(&mut server, &mut ann, &format!("Ann at turn {turn}"));
            }
        }
        same(&mut server, bea.as_mut().unwrap(), "Bea, who joined halfway");
        assert!(server.tick() >= 1200);
        // (Something happened worth mirroring: the dig changed blocks, the workers were trained.)
        let dug = server.world().resource::<vs_voxel::VoxelWorld>().changes().count();
        let workers = server.world().query::<&vs_sim::workers::Worker>().iter(server.world()).count();
        assert!(dug > 10 && workers >= 14, "{dug} blocks dug, {workers} workers");
    }
}
