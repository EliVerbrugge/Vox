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
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::players::PlayerId as Player;
use vs_game::replica::{Frame, Replicator};

/// What a match's thread sends back: a turn's frame for everyone, or what someone joining
/// needs (a save and a full frame).
#[derive(Debug)]
pub enum SimOut {
    Frame(Vec<u8>),
    Joined { conn: crate::room::ConnId, save: String, full: Vec<u8> },
}

/// Where a match's thread delivers its output: (lobby code, output).
pub type SimSink = std::sync::Arc<dyn Fn(&str, SimOut) + Send + Sync>;

enum SimIn {
    Turn(Vec<(u8, PlayerCommand)>),
    Join(crate::room::ConnId),
}

/// Turns between a match's load reports in the log (a minute's worth).
const REPORT_EVERY: u32 = (60_000 / vs_net_protocol::TURN_MS) as u32;

/// A match's load, logged every minute (`vs_core::profile` scopes are per thread, so each
/// match's thread measures its own): how long its turns took against the turn clock, and the
/// parts that took longest. To dig further, see `scripts/profile-server.sh`.
#[derive(Default)]
struct Load {
    turns: Vec<f64>,
}

impl Load {
    fn turn(&mut self, ms: f64) {
        self.turns.push(ms);
    }

    fn report(&mut self) -> Option<String> {
        if self.turns.len() < REPORT_EVERY as usize {
            return None;
        }
        let mut t = std::mem::take(&mut self.turns);
        t.sort_by(|a, b| a.total_cmp(b));
        let total: f64 = t.iter().sum();
        let busy = total / (t.len() as f64 * vs_net_protocol::TURN_MS as f64) * 100.0;
        let mut parts = vs_core::profile::take();
        parts.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
        let top: Vec<String> = parts.iter().take(5).map(|(name, s)| format!("{name} {:.0}% (worst {:.1} ms)", s.total_ms / total.max(1e-9) * 100.0, s.max_ms)).collect();
        Some(format!(
            "turns mean {:.1} ms, p99 {:.1}, worst {:.1} (the clock allows {} ms; {busy:.0}% of a core); {}",
            total / t.len() as f64,
            t[(t.len() * 99 / 100).min(t.len() - 1)],
            t[t.len() - 1],
            vs_net_protocol::TURN_MS,
            top.join(", ")
        ))
    }
}

/// A match simulated on a thread of its own (a slow match never holds up the server's clock or
/// the other matches). Dropping the handle ends the thread.
pub struct SimHandle {
    tx: std::sync::mpsc::Sender<SimIn>,
}

impl SimHandle {
    pub fn spawn(code: String, config: vs_game::maps::GameConfig, turn_ticks: u32, sink: SimSink) -> Self {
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
                        let t = std::time::Instant::now();
                        let frame = sim.turn(cmds);
                        load.turn(t.elapsed().as_secs_f64() * 1000.0);
                        if let Some(report) = load.report() {
                            log::info!("match {code}: {report}");
                        }
                        sink(&code, SimOut::Frame(frame.encode()));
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
    pub fn turn(&self, cmds: Vec<(u8, PlayerCommand)>) {
        let _ = self.tx.send(SimIn::Turn(cmds));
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
}

impl MatchSim {
    /// The match `config` describes, as every client builds it.
    pub fn new(config: &vs_game::maps::GameConfig, turn_ticks: u32) -> Self {
        let mut app = vs_game::build_app_with(config);
        let replicator = Replicator::new(&mut app.world);
        Self { app, replicator, turn_ticks: turn_ticks.max(1), players: vs_game::players::count_in(config) }
    }

    /// One turn: these orders (each for the player who sent it), then the turn's ticks. What
    /// changed, for everyone.
    pub fn turn(&mut self, cmds: Vec<(u8, PlayerCommand)>) -> Frame {
        {
            let mut queue = self.app.world.resource_mut::<CommandQueue>();
            for (p, c) in cmds {
                if (p as usize) < self.players {
                    queue.push_as(Player(p), c);
                }
            }
        }
        for _ in 0..self.turn_ticks {
            self.app.run_tick();
        }
        self.replicator.capture(&mut self.app.world)
    }

    /// [`MatchSim::turn`], adding each tick's time (ms) to `ticks` (profiling).
    pub fn turn_timed(&mut self, cmds: Vec<(u8, PlayerCommand)>, ticks: &mut impl Extend<f64>) -> Frame {
        {
            let mut queue = self.app.world.resource_mut::<CommandQueue>();
            for (p, c) in cmds {
                if (p as usize) < self.players {
                    queue.push_as(Player(p), c);
                }
            }
        }
        for _ in 0..self.turn_ticks {
            let t = std::time::Instant::now();
            self.app.run_tick();
            ticks.extend([t.elapsed().as_secs_f64() * 1000.0]);
        }
        let _scope = vs_core::profile::scope("frame capture");
        self.replicator.capture(&mut self.app.world)
    }

    /// For someone joining now: a save of the game and a frame listing everything, then the
    /// frames of the turns after this one.
    pub fn join(&mut self) -> (String, Frame) {
        (vs_game::save::to_json(&mut self.app.world), Replicator::full_frame(&mut self.app.world))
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
    use vs_game::replica::{Mirror, fingerprint};

    #[test]
    fn a_match_reports_its_load_once_a_minute() {
        let mut load = Load::default();
        for i in 0..REPORT_EVERY - 1 {
            load.turn(if i == 7 { 40.0 } else { 2.0 });
            assert!(load.report().is_none(), "not before a minute's turns");
        }
        load.turn(2.0);
        let r = load.report().expect("a minute's worth");
        assert!(r.contains("worst 40.0") && r.contains("mean 2.0"), "{r}");
        assert!(load.report().is_none(), "and then another minute");
    }

    fn config() -> vs_game::maps::GameConfig {
        vs_game::maps::GameConfig {
            players: 2,
            world: vs_game::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() },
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
        let ground = |s: &mut MatchSim, x: i32, z: i32| s.world().resource::<vs_game::nav::Navigation>().surface_at(vs_core::glam::IVec2::new(x, z)).map_or(20, |p| p.y);
        for turn in 0..600u32 {
            let mut cmds = Vec::new();
            if turn == 5 {
                // A small pit beside Ann's keep.
                let c = server.world().resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[Player(0)].center();
                let at = vs_core::glam::IVec2::new(c.x as i32 + 10, c.z as i32);
                let g = ground(&mut server, at.x, at.y);
                cmds.push((0, PlayerCommand::TrainWorker));
                cmds.push((0, PlayerCommand::DigArea { min: at - vs_core::glam::IVec2::splat(2), max: at + vs_core::glam::IVec2::splat(2), floor: g - 2 }));
                cmds.push((1, PlayerCommand::TrainWorker));
            }
            if turn == 300 {
                // Bea joins: the game as a save, then everything as it is.
                let (save, full) = server.join();
                let mut app = vs_game::save::load_json(&save).expect("the save loads");
                vs_game::players::set_local(&mut app.world, Player(1));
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
        let workers = server.world().query::<&vs_game::workers::Worker>().iter(server.world()).count();
        assert!(dug > 10 && workers >= 14, "{dug} blocks dug, {workers} workers");
    }
}
