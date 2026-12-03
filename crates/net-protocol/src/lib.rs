//! Lockstep multiplayer: what clients and the server say to each other, and the client-side
//! driver that runs the game on network turns.
//!
//! The server is the clock. Every [`TURN_MS`] it broadcasts a [`ServerMsg::Turn`] with every
//! command players sent since the last one; each turn is [`TURN_TICKS`] simulation ticks. All
//! clients run the same turns on the same deterministic simulation, so they stay in step by
//! exchanging only commands. Every [`HASH_EVERY`] ticks clients report a state hash; the
//! server compares them and announces a [`ServerMsg::Desync`] if they differ.
//!
//! Catching up: a player who dropped out comes back with [`ClientMsg::Rejoin`] and the token
//! they were given at the start. The server asks a player who stayed for a snapshot (a save of
//! the game after the last turn they ran, [`ServerMsg::SnapshotRequest`]) and sends it to
//! *everyone* with the turns since ([`ServerMsg::Resync`]): all clients reload the same state,
//! so they stay in step even though a save doesn't hold every scrap of state a running game has.
//! A desync is mended the same way, from a player who agrees with the majority.
//!
//! Messages are JSON text for now (easy to read in browser dev tools).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use vs_core::App;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::maps::ConfigWire;

/// Bumped on any incompatible change to the messages below.
pub const PROTOCOL: u32 = 14;
/// Simulation ticks per turn (the game runs at 30 Hz: one turn = 66 ms).
pub const TURN_TICKS: u32 = 2;
pub const TURN_MS: u64 = 66;
/// Clients report a state hash this often (ticks).
pub const HASH_EVERY: u64 = 30;
/// Most teams to choose from in a lobby.
pub const MAX_TEAMS: u8 = 4;
/// Most players in one match (the world is built for up to this many keeps).
pub const MAX_PLAYERS: u8 = 8;
/// Longest chat message the server passes on (characters).
pub const MAX_CHAT: usize = 240;
/// Longest player or lobby name the server keeps.
pub const MAX_NAME: usize = 24;

/// A player's number in a started match: 0, 1, 2, … in the order they joined the lobby.
pub type PlayerId = u8;

/// Fewest players a match can start with: a last-keep-standing game needs someone to beat.
pub fn min_players(mode: vs_game::maps::MatchMode) -> u8 {
    match mode {
        vs_game::maps::MatchMode::LastKeepStanding => 2,
        _ => 1,
    }
}

/// How a client moves through the server: it connects and says [`ClientMsg::Hello`], browses
/// lobbies, creates or joins one, and the lobby's host starts the match. From then on the
/// lobby is a lockstep room: the server sends turns and the client sends commands and hashes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message after connecting.
    Hello { protocol: u32, version: String },
    /// Ask for the open public lobbies (answered with [`ServerMsg::Lobbies`]).
    ListLobbies,
    /// Open a lobby and become its host. `private`: only joinable by its code.
    CreateLobby { name: String, player: String, max_players: u8, mode: vs_game::maps::MatchMode, private: bool },
    /// Join a lobby by its code.
    JoinLobby { code: String, player: String },
    /// Leave the lobby (or the match). The next player in the lobby becomes host.
    LeaveLobby,
    /// The host starts the match with everyone who is in the lobby.
    StartGame,
    /// In the lobby: play on this team (1 and up) in a last-keep-standing match, or alone (0).
    SetTeam(u8),
    /// The host picks the map (`vs_game::maps::presets` index, or a map of their own: name and
    /// `BiomeMap::to_digits`), difficulty (`EnemySettings::presets` index), whether enemies
    /// come at all, and what everyone starts with.
    LobbySettings {
        map: u8,
        difficulty: u8,
        creative: bool,
        pick_starts: bool,
        #[serde(default)]
        custom_map: Option<(String, String)>,
        #[serde(default)]
        start: vs_game::maps::StartSettings,
    },
    /// The host ends the match and brings everyone still here back to the lobby (a rematch).
    EndMatch,
    /// While players pick their starts: this spot (x, z) is mine.
    PickStart([i32; 2]),
    /// Commands the player issued, to run in `turn` (the newest turn this client has, plus the
    /// order delay from [`ServerMsg::Ping`]: so every player's orders take equally long). Late
    /// ones go in the server's next turn.
    Commands { turn: u32, cmds: Vec<PlayerCommand> },
    /// The answer to [`ServerMsg::Ping`].
    Pong(u32),
    /// The simulation's state hash after `tick`.
    Hash { tick: u64, hash: u64 },
    /// Back into a running match after dropping out, with the token from its [`ServerMsg::Start`].
    Rejoin { code: String, token: String },
    /// Say something to everyone in the lobby or match.
    Chat(String),
    /// The game as a save (`vs_game::save`), asked for with [`ServerMsg::SnapshotRequest`]:
    /// `turn` is the next turn this client would run.
    Snapshot { turn: u32, data: String },
}

/// A run of turns, oldest first: (turn number, commands).
pub type Turns = Vec<(u32, Vec<(PlayerId, PlayerCommand)>)>;

/// One open lobby in the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LobbyInfo {
    pub code: String,
    pub name: String,
    pub host: String,
    pub players: u8,
    pub max_players: u8,
    pub mode: vs_game::maps::MatchMode,
}

/// The lobby you are in, as you see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LobbyView {
    pub code: String,
    pub name: String,
    pub private: bool,
    pub mode: vs_game::maps::MatchMode,
    pub max_players: u8,
    /// Names, in join order; the first is the host.
    pub players: Vec<String>,
    /// Your place in `players`.
    pub you: u8,
    /// Each player's team (0: alone), as in `players`.
    #[serde(default)]
    pub teams: Vec<u8>,
    /// The host's choices: map preset, difficulty preset (`None`: the server's), no enemies.
    #[serde(default)]
    pub map: Option<u8>,
    #[serde(default)]
    pub difficulty: Option<u8>,
    #[serde(default)]
    pub creative: bool,
    /// Players pick where they start before the match (otherwise the sites are dealt at random).
    #[serde(default)]
    pub pick_starts: bool,
    /// Players are picking their starts right now.
    #[serde(default)]
    pub picking: Option<Picking>,
    /// The host's own map instead of a preset: its name.
    #[serde(default)]
    pub custom_map: Option<String>,
    /// What everyone starts with.
    #[serde(default)]
    pub start: vs_game::maps::StartSettings,
    /// The match can start with this many players.
    pub min_to_start: u8,
}

/// The start-picking phase: the match's config (to draw its map), seconds left, and each
/// player's pick so far.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Picking {
    pub config: ConfigWire,
    pub seconds_left: u32,
    pub picks: Vec<Option<[i32; 2]>>,
}

/// How long players have to pick their starts (seconds).
pub const PICK_SECS: u32 = 60;

/// What a client shows of the lobby side of the connection: the open lobbies, the lobby it is
/// in (if any) and the last thing the server said about a request that didn't work. The
/// simulation worker keeps it and hands it to the page as JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LobbyUi {
    /// The server has sent its first list: the connection works and the lobby screens can show.
    /// (Without it an empty first list would look like "nothing changed".)
    pub ready: bool,
    pub lobbies: Vec<LobbyInfo>,
    pub lobby: Option<LobbyView>,
    pub notice: String,
}

impl LobbyUi {
    /// Take in a server message. True if what's shown changed.
    pub fn apply(&mut self, msg: &ServerMsg) -> bool {
        let before = self.clone();
        match msg {
            ServerMsg::Lobbies(list) => {
                self.lobbies = list.clone();
                self.ready = true;
            }
            ServerMsg::Lobby(view) => {
                self.lobby = Some(view.clone());
                self.notice.clear();
            }
            ServerMsg::Left => self.lobby = None,
            ServerMsg::Notice(why) => self.notice = why.clone(),
            // Turned away (most often an older copy of the game, cached by the browser): say
            // so, rather than show an empty list of lobbies.
            ServerMsg::Refused(why) => {
                self.ready = true;
                self.notice = refused_notice(why);
            }
            _ => {}
        }
        *self != before
    }
}

/// What to tell a player the server turned away.
pub fn refused_notice(why: &str) -> String {
    if why.starts_with("game version") || why.starts_with("protocol") {
        format!("This copy of the game doesn't match the server's ({why}): reload the page (Ctrl+Shift+R) to get the one it runs.")
    } else {
        format!("The server turned us away: {why}")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// The open public lobbies.
    Lobbies(Vec<LobbyInfo>),
    /// You are in this lobby; sent again whenever it changes.
    Lobby(LobbyView),
    /// You are no longer in a lobby.
    Left,
    /// Build this game as player `player`; turns follow. `token` gets this player back into the
    /// match if they drop out (keep it with the lobby code).
    /// `server_run`: the server simulates the match and sends [`ServerMsg::Frame`]s; the client
    /// builds the world from `config` and only mirrors it (else: lockstep turns).
    Start { config: ConfigWire, players: u8, player: PlayerId, turn_ticks: u32, names: Vec<String>, token: String, #[serde(default)] server_run: bool },
    /// Send a [`ClientMsg::Snapshot`] of the game as it is now (someone is catching up).
    SnapshotRequest,
    /// Throw the game away and continue from this snapshot (a save) as player `player`: run
    /// `turns` (starting with turn `turn`), then the turns that follow as usual.
    /// In a server-run match `turns` is empty and a [`ServerMsg::Frame`] listing everything
    /// follows; frames before this message are for the game being thrown away.
    Resync { turn: u32, player: PlayerId, turn_ticks: u32, names: Vec<String>, snapshot: String, turns: Turns, #[serde(default)] server_run: bool },
    /// A server-run match's frame (`vs_game::replica::Frame`, encoded): what changed. Sent as a
    /// binary message, not JSON.
    #[serde(skip)]
    Frame(Vec<u8>),
    /// Who is connected, by player number.
    Presence(Vec<bool>),
    /// Someone in the lobby or match said something. `player`: their number once the match runs.
    Chat { from: String, player: Option<PlayerId>, text: String },
    /// The host ended the match: leave the game for the lobby (a [`ServerMsg::Lobby`] follows).
    BackToLobby,
    /// [`ClientMsg::Rejoin`] didn't work (the match is over, or the token is wrong): forget it.
    RejoinFailed(String),
    /// Run these commands, then `turn_ticks` ticks. Turns arrive in order, starting at 0.
    Turn { n: u32, cmds: Vec<(PlayerId, PlayerCommand)> },
    /// Answer with [`ClientMsg::Pong`] (the server measures each player's round trip). `delay`:
    /// turns ahead to schedule orders, for everyone (sized to the slowest connection);
    /// `rtt_ms`: this player's own round trip.
    Ping { seq: u32, delay: u32, rtt_ms: u32 },
    /// Clients disagreed about the state after `tick`.
    Desync { tick: u64, hashes: Vec<(PlayerId, u64)> },
    /// A request that couldn't be done (lobby full, no such code, …); the connection stays.
    Notice(String),
    /// Not accepted (wrong version, server full, …); the server closes the connection.
    Refused(String),
}

pub fn encode<T: Serialize>(msg: &T) -> String {
    serde_json::to_string(msg).expect("protocol messages serialize")
}

pub fn decode<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| format!("bad message: {e}"))
}

/// Order delay (turns) until the server has measured everyone's round trip.
pub const DEFAULT_DELAY: u32 = 2;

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
    /// Turns ahead orders are scheduled (from the server's pings; 0: not heard yet).
    delay: u32,
    /// This client's round trip to the server (ms), as the server measured it.
    rtt_ms: u32,
    /// Hashes to send to the server.
    hashes: Vec<ClientMsg>,
}

impl Lockstep {
    pub fn new(turn_ticks: u32) -> Self {
        Self { turn_ticks: turn_ticks.max(1), ..Default::default() }
    }

    /// Continue a reloaded game ([`ServerMsg::Resync`]): `turns` from turn `turn` on are queued.
    pub fn resume(turn_ticks: u32, turn: u32, turns: Turns) -> Self {
        let mut lock = Self { turn_ticks: turn_ticks.max(1), next_turn: turn, ..Default::default() };
        for (n, cmds) in turns {
            lock.push_turn(n, cmds);
        }
        lock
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

    /// Ticks each turn runs.
    pub fn turn_ticks(&self) -> u32 {
        self.turn_ticks
    }

    /// The next turn to run.
    pub fn next_turn(&self) -> u32 {
        self.next_turn
    }

    /// Commands the local player issued since the last call, to send to the server: to run
    /// [`Lockstep::delay`] turns after the newest one in.
    pub fn outgoing_commands(&mut self, app: &mut App) -> Option<ClientMsg> {
        let cmds = app.world.resource_mut::<CommandQueue>().drain();
        let turn = self.next_turn + self.turns.len() as u32 + self.delay();
        (!cmds.is_empty()).then_some(ClientMsg::Commands { turn, cmds })
    }

    /// The server's ping: note the delay and our round trip; the answer to send back.
    pub fn ping(&mut self, seq: u32, delay: u32, rtt_ms: u32) -> ClientMsg {
        self.delay = delay;
        self.rtt_ms = rtt_ms;
        ClientMsg::Pong(seq)
    }

    /// Turns between issuing an order and it running (the same for every player).
    pub fn delay(&self) -> u32 {
        if self.delay == 0 { DEFAULT_DELAY } else { self.delay }
    }

    /// This client's round trip to the server (ms; 0 until measured).
    pub fn rtt_ms(&self) -> u32 {
        self.rtt_ms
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

/// The game as a snapshot for [`ClientMsg::Snapshot`].
pub fn snapshot(app: &mut App, lock: &Lockstep) -> ClientMsg {
    ClientMsg::Snapshot { turn: lock.next_turn(), data: vs_game::save::to_json(&mut app.world) }
}

/// The game to continue with after a [`ServerMsg::Resync`]: the snapshot, played as `player`.
pub fn resync_app(snapshot: &str, player: PlayerId, names: Vec<String>) -> Result<App, String> {
    let mut app = vs_game::save::load_json(snapshot)?;
    vs_game::players::set_local(&mut app.world, vs_game::players::PlayerId(player));
    app.world.insert_resource(vs_game::players::PlayerNames(names));
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_lobby_list_counts_as_a_change_even_when_it_is_empty() {
        let mut ui = LobbyUi::default();
        assert!(ui.apply(&ServerMsg::Lobbies(vec![])), "an empty first list still means \"connected\"");
        assert!(!ui.apply(&ServerMsg::Lobbies(vec![])), "the same list again changes nothing");
        assert!(ui.apply(&ServerMsg::Notice("no".into())));
        assert!(!ui.apply(&ServerMsg::Turn { n: 0, cmds: vec![] }), "game messages aren't lobby state");
    }

    #[test]
    fn being_turned_away_for_an_old_copy_says_to_reload() {
        let mut ui = LobbyUi::default();
        assert!(ui.apply(&ServerMsg::Refused("game version 0.12.0, server runs 0.13.0".into())));
        assert!(ui.ready && ui.notice.contains("reload the page"), "{}", ui.notice);
    }
}
