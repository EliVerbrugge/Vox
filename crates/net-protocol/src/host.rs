//! The match: the game run for its players, who speak to it through the protocol. The server
//! runs one per lobby (on a thread of its own, `vs-server`); in the browser, single player runs
//! one in the simulation worker ([`LocalMatch`]), so both are one client path.
//!
//! [`MatchSim`] runs the game and works out what each player is told: the answers to their
//! commands, their plans, and the feeds (tiles, records and blocks). All of it is filtered by
//! what each player sees (fog of war, `vs_sim::vision`).

use std::collections::VecDeque;

use vs_core::App;
use vs_sim::commands::{Answer, CommandAnswers, CommandQueue, PlayerCommand};
use vs_sim::players::PlayerId as Player;

use crate::{ClientMsg, Feed, ServerMsg};

/// A player's command: the player, its sequence number (0: no answer wanted), the command.
pub type Order = (u8, u32, PlayerCommand);

pub struct MatchSim {
    app: App,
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
    /// Since someone first watched the blocks: what each watcher is owed.
    block_viewer: Option<vs_sim::view::BlockViewer>,
    /// The last turn's blocks, one per player (not yet taken).
    blocks: Option<Vec<vs_sim::view::Blocks>>,
}

impl MatchSim {
    /// The match `config` describes, as every client builds it.
    pub fn new(config: &vs_sim::maps::GameConfig, turn_ticks: u32) -> Self {
        Self::from_app(vs_sim::build_app_with(config), turn_ticks)
    }

    /// The match `app` holds (just built, or loaded from a save), from now on.
    pub fn from_app(app: App, turn_ticks: u32) -> Self {
        let players = vs_sim::players::count(&app.world);
        Self { app, turn_ticks: turn_ticks.max(1), players, viewer: None, states: None, tiles_watched: false, tiles: None, block_viewer: None, blocks: None }
    }

    /// One turn: these orders (each for the player who sent it), then the turn's ticks. What
    /// changed waits in the feeds' `…_changes`.
    pub fn turn(&mut self, cmds: Vec<Order>) {
        self.run(cmds, self.turn_ticks)
    }

    /// These orders, then `ticks` ticks (a turn of any length: single player runs as many as
    /// real time asks for).
    pub fn run(&mut self, cmds: Vec<Order>, ticks: u32) {
        self.queue(cmds);
        for _ in 0..ticks {
            self.app.run_tick();
        }
        self.capture()
    }

    /// The turn's changes, for the feeds anyone watches.
    fn capture(&mut self) {
        // Each player's sight (the same changes for every feed).
        let sight = {
            let _scope = vs_core::profile::scope("sight");
            vs_sim::vision::ensure(&mut self.app.world);
            vs_sim::vision::refresh(&mut self.app.world)
        };
        // (Effects are shown once: the records' events.)
        let effects = self.app.world.resource_mut::<vs_sim::effects::Effects>().drain_events();
        if let Some(v) = &mut self.block_viewer {
            let _scope = vs_core::profile::scope("blocks");
            self.blocks = Some(v.update(&mut self.app.world, sight.as_deref()));
        }
        if let Some(v) = &mut self.viewer {
            let _scope = vs_core::profile::scope("state records");
            self.states = Some(v.update(&mut self.app.world, &effects, sight.as_deref()));
        }
        if self.tiles_watched {
            let world = &mut self.app.world;
            let all = vs_sim::tiles::take_changes(world);
            let per: Vec<vs_sim::tiles::TileChanges> =
                (0..self.players).map(|p| vs_sim::tiles::changes_for(world, &all, Player(p as u8), sight.as_ref().and_then(|s| s.get(p)).map(|v| v.as_slice()))).collect();
            self.tiles = per.iter().any(|t| !t.tiles.is_empty()).then_some(per);
        }
    }

    /// Every block changed that `player` sees, for them starting to watch the blocks (the
    /// blocks of every turn after this one follow).
    pub fn full_blocks(&mut self, player: u8) -> vs_sim::view::Blocks {
        let world = &mut self.app.world;
        let v = self.block_viewer.get_or_insert_with(|| vs_sim::view::BlockViewer::new(world));
        v.full(world, Player(player.min(self.players.saturating_sub(1) as u8)))
    }

    /// The last turn's blocks, one per player (`None` if nobody watches, or nothing changed
    /// for anyone).
    pub fn block_changes(&mut self) -> Option<Vec<vs_sim::view::Blocks>> {
        self.blocks.take().filter(|b| b.iter().any(|b| !b.is_empty()))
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
    pub fn turn_timed(&mut self, cmds: Vec<Order>, ticks: &mut impl Extend<f64>) {
        self.run_timed(cmds, self.turn_ticks, ticks)
    }

    /// [`MatchSim::run`], adding each tick's time (ms) to `ticks` (profiling).
    pub fn run_timed(&mut self, cmds: Vec<Order>, n: u32, ticks: &mut impl Extend<f64>) {
        self.queue(cmds);
        for _ in 0..n {
            let t = std::time::Instant::now();
            self.app.run_tick();
            ticks.extend([t.elapsed().as_secs_f64() * 1000.0]);
        }
        let _scope = vs_core::profile::scope("feeds");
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

    pub fn app(&mut self) -> &mut App {
        &mut self.app
    }
}


/// A match on this machine, spoken to through the protocol as the server is: [`ClientMsg`]s in
/// ([`LocalMatch::send_as`]), [`ServerMsg`]s out ([`LocalMatch::poll_as`]), a seat for each
/// player. Single player in the browser's simulation worker uses its local player's seat
/// ([`LocalMatch::send`], [`LocalMatch::poll`]); the headless client (`crates/bot`) plays every
/// seat. The lobby side of the protocol has no meaning here (there's no lobby): those messages
/// are ignored, and so is the server's turn clock (the match runs when [`LocalMatch::run`]
/// says, as many ticks as it says).
pub struct LocalMatch {
    sim: MatchSim,
    /// The local player (whose seat [`LocalMatch::send`] and [`LocalMatch::poll`] use).
    player: u8,
    /// Actions sent since the last run, as orders for it.
    orders: Vec<Order>,
    seats: Vec<Seat>,
}

/// What one player is told, and what they asked for.
struct Seat {
    out: VecDeque<ServerMsg>,
    /// Feeds watched.
    tiles: bool,
    state: bool,
    blocks: bool,
}

impl LocalMatch {
    /// The game `app` holds, played by its local player and anyone else at the other seats.
    pub fn new(app: App) -> Self {
        let player = app.world.resource::<CommandQueue>().local.0;
        let sim = MatchSim::from_app(app, 1);
        let seats = (0..sim.players).map(|_| Seat { out: VecDeque::new(), tiles: false, state: false, blocks: false }).collect();
        Self { sim, player, orders: Vec::new(), seats }
    }

    /// Players (seats) in the match.
    pub fn players(&self) -> u8 {
        self.seats.len() as u8
    }

    /// A message from the local player, as the server would take it.
    pub fn send(&mut self, msg: ClientMsg) {
        self.send_as(self.player, msg);
    }

    /// A message from player `p` (a seat past the match's players: ignored).
    pub fn send_as(&mut self, p: u8, msg: ClientMsg) {
        let Some(seat) = self.seats.get_mut(p as usize) else { return };
        match msg {
            ClientMsg::Actions(actions) => self.orders.extend(actions.into_iter().map(|(seq, a)| (p, seq, a.command()))),
            ClientMsg::Plan { seq, action } => {
                let plan = self.sim.plan(p, &action);
                seat.out.push_back(ServerMsg::Planned { seq, plan });
            }
            ClientMsg::Watch(Feed::Tiles) => {
                seat.tiles = true;
                let map = self.sim.map(p);
                seat.out.push_back(ServerMsg::Map(map));
            }
            ClientMsg::Watch(Feed::State) => {
                seat.state = true;
                let state = self.sim.full_state(p);
                seat.out.push_back(ServerMsg::State(Box::new(state)));
            }
            ClientMsg::Watch(Feed::Blocks) => {
                seat.blocks = true;
                let blocks = self.sim.full_blocks(p);
                seat.out.push_back(ServerMsg::Blocks(Box::new(blocks)));
            }
            ClientMsg::Unwatch(Feed::Tiles) => seat.tiles = false,
            ClientMsg::Unwatch(Feed::State) => seat.state = false,
            ClientMsg::Unwatch(Feed::Blocks) => seat.blocks = false,
            // (No lobby, no connection to measure, nobody to chat with or rejoin.)
            ClientMsg::Hello { .. }
            | ClientMsg::ListLobbies
            | ClientMsg::CreateLobby { .. }
            | ClientMsg::JoinLobby { .. }
            | ClientMsg::LeaveLobby
            | ClientMsg::StartGame
            | ClientMsg::SetTeam(_)
            | ClientMsg::LobbySettings { .. }
            | ClientMsg::LobbyRules(_)
            | ClientMsg::EndMatch
            | ClientMsg::PickStart(_)
            | ClientMsg::Pong(_)
            | ClientMsg::Rejoin { .. }
            | ClientMsg::Chat(_) => {}
        }
    }

    /// Run `ticks` ticks, the actions sent since the last run going in first; what each player
    /// is told about them waits in [`LocalMatch::poll_as`]: their answers and the feeds they
    /// watch, as the server sends them after a turn.
    pub fn run(&mut self, ticks: u32) {
        self.sim.run(std::mem::take(&mut self.orders), ticks);
        self.tell();
    }

    /// [`LocalMatch::run`], each tick's time (ms) going to `tick_ms` (profiling).
    pub fn run_timed(&mut self, ticks: u32, tick_ms: &mut impl Extend<f64>) {
        self.sim.run_timed(std::mem::take(&mut self.orders), ticks, tick_ms);
        self.tell();
    }

    /// What each player is told after a run.
    fn tell(&mut self) {
        let answers = self.sim.answers();
        // (Worked out for every player once anyone watches.)
        let mut states = self.sim.state_changes().map(|s| s.into_iter());
        let mut tiles = self.sim.tile_changes().map(|t| t.into_iter());
        let mut blocks = self.sim.block_changes().map(|b| b.into_iter());
        for (p, seat) in self.seats.iter_mut().enumerate() {
            // (Blocks first: the records may speak of what they built.)
            if let Some(b) = blocks.as_mut().and_then(|b| b.next()).filter(|b| seat.blocks && !b.is_empty()) {
                seat.out.push_back(ServerMsg::Blocks(Box::new(b)));
            }
            let mine: Vec<Answer> = answers.iter().filter(|(q, _)| *q as usize == p).map(|(_, a)| a.clone()).collect();
            if !mine.is_empty() {
                seat.out.push_back(ServerMsg::Answers(mine));
            }
            if let Some(s) = states.as_mut().and_then(|s| s.next()).filter(|s| seat.state && !s.is_empty()) {
                seat.out.push_back(ServerMsg::State(Box::new(s)));
            }
            if let Some(t) = tiles.as_mut().and_then(|t| t.next()).filter(|t| seat.tiles && !t.tiles.is_empty()) {
                seat.out.push_back(ServerMsg::Tiles(t));
            }
        }
    }

    /// What the match told the local player since the last call.
    pub fn poll(&mut self) -> Vec<ServerMsg> {
        self.poll_as(self.player)
    }

    /// What the match told player `p` since the last call.
    pub fn poll_as(&mut self, p: u8) -> Vec<ServerMsg> {
        self.seats.get_mut(p as usize).map_or_else(Vec::new, |s| s.out.drain(..).collect())
    }

    pub fn player(&self) -> u8 {
        self.player
    }

    /// The game's tick.
    pub fn tick(&self) -> u64 {
        self.sim.tick()
    }

    /// The match itself (to profile it).
    pub fn sim(&mut self) -> &mut MatchSim {
        &mut self.sim
    }

    /// The game (to save it, mesh its chunks, …).
    pub fn app(&mut self) -> &mut App {
        self.sim.app()
    }
}
