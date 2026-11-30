//! Lockstep multiplayer: what clients and the server say to each other, and the client-side
//! driver that runs the game on network turns.
//!
//! The server is the clock. Every [`TURN_MS`] it broadcasts a [`ServerMsg::Turn`] with every
//! command players sent since the last one; each turn is [`TURN_TICKS`] simulation ticks. All
//! clients run the same turns on the same deterministic simulation, so they stay in step by
//! exchanging only commands. Every [`HASH_EVERY`] ticks clients report a state hash; the
//! server compares them and announces a [`ServerMsg::Desync`] if they differ.
//!
//! Messages are JSON text for now (easy to read in browser dev tools).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use vs_core::App;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::maps::ConfigWire;

/// Bumped on any incompatible change to the messages below.
pub const PROTOCOL: u32 = 1;
/// Simulation ticks per turn (the game runs at 30 Hz: one turn = 66 ms).
pub const TURN_TICKS: u32 = 2;
pub const TURN_MS: u64 = 66;
/// Clients report a state hash this often (ticks).
pub const HASH_EVERY: u64 = 30;

pub type PlayerId = u8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message after connecting. `mode`: how this player would like the match won (the
    /// first to join picks, unless the server was started with a fixed mode).
    Hello {
        protocol: u32,
        version: String,
        #[serde(default)]
        mode: Option<vs_game::maps::MatchMode>,
    },
    /// Commands the player issued; the server puts them in its next turn.
    Commands(Vec<PlayerCommand>),
    /// The simulation's state hash after `tick`.
    Hash { tick: u64, hash: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// Accepted; the game starts when `needed` players are connected.
    Welcome { player: PlayerId, connected: u8, needed: u8 },
    /// Someone joined or left the lobby.
    Lobby { connected: u8, needed: u8 },
    /// Build this game; turns follow.
    Start { config: ConfigWire, players: u8, turn_ticks: u32 },
    /// Run these commands, then `turn_ticks` ticks. Turns arrive in order, starting at 0.
    Turn { n: u32, cmds: Vec<(PlayerId, PlayerCommand)> },
    /// Clients disagreed about the state after `tick`.
    Desync { tick: u64, hashes: Vec<(PlayerId, u64)> },
    /// Not accepted (wrong version, game full, …).
    Refused(String),
}

pub fn encode<T: Serialize>(msg: &T) -> String {
    serde_json::to_string(msg).expect("protocol messages serialize")
}

pub fn decode<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| format!("bad message: {e}"))
}

/// The game version clients must match (save-format semver; see `vs_game::save`).
pub fn version() -> String {
    vs_game::save::VERSION.to_string()
}

/// Client side of lockstep: queues turns from the server and runs them on the game.
///
/// The driver calls [`Lockstep::run`] every frame. Local commands never go straight into the
/// game: [`Lockstep::outgoing_commands`] takes them out of the [`CommandQueue`] to send, and
/// they come back inside a turn, at the same moment for every player.
#[derive(Debug, Default)]
pub struct Lockstep {
    turns: VecDeque<(u32, Vec<(PlayerId, PlayerCommand)>)>,
    next_turn: u32,
    turn_ticks: u32,
    /// Hashes to send to the server.
    hashes: Vec<ClientMsg>,
}

impl Lockstep {
    pub fn new(turn_ticks: u32) -> Self {
        Self { turn_ticks: turn_ticks.max(1), ..Default::default() }
    }

    /// A turn arrived. Out-of-order or repeated turns are a server bug; they're ignored.
    pub fn push_turn(&mut self, n: u32, cmds: Vec<(PlayerId, PlayerCommand)>) {
        let expected = self.next_turn + self.turns.len() as u32;
        if n == expected {
            self.turns.push_back((n, cmds));
        }
    }

    /// Turns received but not run yet (how far behind this client is).
    pub fn backlog(&self) -> usize {
        self.turns.len()
    }

    /// The next turn to run.
    pub fn next_turn(&self) -> u32 {
        self.next_turn
    }

    /// Commands the local player issued since the last call, to send to the server.
    pub fn outgoing_commands(&mut self, app: &mut App) -> Option<ClientMsg> {
        let cmds = app.world.resource_mut::<CommandQueue>().drain();
        (!cmds.is_empty()).then_some(ClientMsg::Commands(cmds))
    }

    /// Run up to `max_turns` queued turns. A client that fell behind (background tab) catches
    /// up a few turns per frame. Returns the number of turns run.
    pub fn run(&mut self, app: &mut App, max_turns: usize) -> usize {
        let mut ran = 0;
        while ran < max_turns {
            let Some((_, cmds)) = self.turns.pop_front() else { break };
            {
                let players = vs_game::players::count_in(app.world.resource::<vs_game::maps::GameConfig>());
                let mut queue = app.world.resource_mut::<CommandQueue>();
                // Each command acts for the player who sent it (a number past the game's players
                // would be a server bug: ignored).
                for (p, c) in cmds {
                    if (p as usize) < players {
                        queue.push_as(vs_game::players::PlayerId(p), c);
                    }
                }
            }
            for _ in 0..self.turn_ticks {
                app.run_tick();
                let tick = app.world.resource::<vs_core::Time>().tick;
                if tick.is_multiple_of(HASH_EVERY) {
                    let hash = vs_game::determinism::sim_hash(&mut app.world);
                    self.hashes.push(ClientMsg::Hash { tick, hash });
                }
            }
            self.next_turn += 1;
            ran += 1;
        }
        ran
    }

    /// State hashes computed since the last call, to send to the server.
    pub fn outgoing_hashes(&mut self) -> Vec<ClientMsg> {
        std::mem::take(&mut self.hashes)
    }
}
