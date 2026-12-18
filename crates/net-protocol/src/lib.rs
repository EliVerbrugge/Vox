//! Multiplayer: what clients and the server say to each other.
//!
//! The server runs every match: clients send the actions their player gives
//! ([`ClientMsg::Actions`], `vs_sim::actions`), the server runs them on its next turn (every [`TURN_MS`],
//! [`TURN_TICKS`] simulation ticks) and sends each client what changed, in the feeds it
//! watches. Clients only show the game; they never simulate it. Each action carries a sequence number
//! the client picks, and gets an answer under it ([`ServerMsg::Answers`]): done, or refused
//! and why. [`ClientMsg::Plan`] asks what an action would do without doing it.
//!
//! Catching up: a player who dropped out comes back with [`ClientMsg::Rejoin`] and the token
//! they were given at the start, is told [`ServerMsg::Start`] again, and watches their feeds
//! again (each starts with everything as it is now).
//!
//! The world as tiles (`vs_sim::tiles`) is a feed a client asks for ([`ClientMsg::Watch`]): the
//! whole map once ([`ServerMsg::Map`]), then the tiles that changed after each turn that changed
//! any ([`ServerMsg::Tiles`]).
//!
//! Likewise the game's state as typed records (`vs_sim::view`, [`Feed::State`]): what any client
//! needs to show the game, without linking the simulation. A client that builds the world
//! itself from the match's config (ours, in 3D) keeps it up to date with [`Feed::Blocks`].
//!
//! Messages are JSON text (easy to read in browser dev tools).

pub mod client;
pub mod host;
mod setup;

pub use setup::MatchSetup;

use serde::{Deserialize, Serialize};
use vs_core::App;
use vs_sim::actions::{Action, ActionQueue, Plan};
use vs_sim::commands::Answer;
use vs_sim::maps::ConfigWire;

/// Bumped on any incompatible change to the messages below.
pub const PROTOCOL: u32 = 30;
/// Simulation ticks per turn (the game runs at 30 Hz: one turn = 66 ms).
pub const TURN_TICKS: u32 = 2;
pub const TURN_MS: u64 = 66;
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
pub fn min_players(mode: vs_sim::maps::MatchMode) -> u8 {
    match mode {
        vs_sim::maps::MatchMode::LastKeepStanding => 2,
        _ => 1,
    }
}

/// How a client moves through the server: it connects and says [`ClientMsg::Hello`], browses
/// lobbies, creates or joins one, and the lobby's host starts the match. From then on the
/// lobby is a match: the server sends the feeds the client watches and the client sends its player's commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ClientMsg {
    /// First message after connecting. `protocol` must be the server's [`PROTOCOL`].
    /// `version`: the game's build, for a client that builds the world from the match's config
    /// itself (ours) and watches [`Feed::Blocks`]: it must then be the server's [`version`].
    /// Other clients leave it out. `compress`: send the bigger messages compressed (see
    /// [`deflate`]): binary WebSocket frames of the message's JSON, raw DEFLATE (RFC 1951, what
    /// browsers' `DecompressionStream("deflate-raw")` reads). Small ones still come as text.
    Hello {
        protocol: u32,
        #[serde(default)]
        version: String,
        #[serde(default)]
        compress: bool,
    },
    /// Ask for the open public lobbies (answered with [`ServerMsg::Lobbies`]).
    ListLobbies,
    /// Open a lobby and become its host. `private`: only joinable by its code.
    CreateLobby { name: String, player: String, max_players: u8, mode: vs_sim::maps::MatchMode, private: bool },
    /// Join a lobby by its code.
    JoinLobby { code: String, player: String },
    /// Leave the lobby (or the match). The next player in the lobby becomes host.
    LeaveLobby,
    /// The host starts the match with everyone who is in the lobby.
    StartGame,
    /// In the lobby: play on this team (1 and up) in a last-keep-standing match, or alone (0).
    SetTeam(u8),
    /// The host picks the map (`vs_sim::maps::presets` index, or a map of their own: name and
    /// `BiomeMap::to_digits`), difficulty (`EnemySettings::presets` index; past them, the
    /// server's own enemies), whether enemies come at all, whether there is fog of war, and what
    /// everyone starts with.
    LobbySettings {
        map: u8,
        difficulty: u8,
        creative: bool,
        pick_starts: bool,
        #[serde(default)]
        fog: bool,
        #[serde(default)]
        custom_map: Option<(String, String)>,
        #[serde(default)]
        start: vs_sim::maps::StartSettings,
    },
    /// The host picks the game's rules (before the start): a preset by name
    /// ([`LobbyView::rule_presets`]) or a whole rule set. Refused with a [`ServerMsg::Notice`]
    /// saying what's wrong if the game can't run it.
    LobbyRules(RulesChoice),
    /// The host ends the match and brings everyone still here back to the lobby (a rematch).
    EndMatch,
    /// While players pick their starts: this spot (x, z) is mine.
    PickStart([i32; 2]),
    /// Actions the player gave, each with a sequence number for its answer (0: none wanted),
    /// to run on the server's next turn.
    Actions(Vec<(u32, Action)>),
    /// What would this action do now? Answered with [`ServerMsg::Planned`] under `seq`.
    Plan { seq: u32, action: Action },
    /// In a match: start getting this feed (answered with what it starts from, see [`Feed`]).
    Watch(Feed),
    /// Stop getting this feed.
    Unwatch(Feed),
    /// The answer to [`ServerMsg::Ping`].
    Pong(u32),
    /// Back into a running match after dropping out, with the token from its [`ServerMsg::Start`].
    Rejoin { code: String, token: String },
    /// Say something to everyone in the lobby or match.
    Chat(String),
}

/// The rules a host picks for a lobby.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum RulesChoice {
    /// One of [`LobbyView::rule_presets`], by name.
    Preset(String),
    /// A rule set of the host's own (`vs_sim::rules`; checked against the game's limits).
    Custom(vs_sim::rules::Rules),
}

/// What a client can ask to get as the match goes on. Feeds belong to the connection: after
/// rejoining, ask again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Feed {
    /// The world as tiles: a [`ServerMsg::Map`], then [`ServerMsg::Tiles`] as they change.
    Tiles,
    /// Units, buildings, vehicles, charges, the player's own state, job panel and events, as
    /// typed records (`vs_sim::view`): a full [`ServerMsg::State`], then one per turn with what
    /// changed.
    State,
    /// The world's blocks, for a client that built the world from the match's config (and said
    /// the game's [`version`] in its hello): a full [`ServerMsg::Blocks`] (every block changed
    /// since, where the player sees), then one per turn that changed any they see.
    Blocks,
}

/// One open lobby in the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LobbyInfo {
    pub code: String,
    pub name: String,
    pub host: String,
    pub players: u8,
    pub max_players: u8,
    pub mode: vs_sim::maps::MatchMode,
}

/// The lobby you are in, as you see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LobbyView {
    pub code: String,
    pub name: String,
    pub private: bool,
    pub mode: vs_sim::maps::MatchMode,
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
    /// Fog of war: players only see round their own things (otherwise the whole map).
    #[serde(default)]
    pub fog: bool,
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
    pub start: vs_sim::maps::StartSettings,
    /// The match can start with this many players.
    pub min_to_start: u8,
    /// The rules the match will be played by (their name), and what differs from the standard
    /// rules ("soldier: health 25 → 50").
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub rule_changes: Vec<String>,
    /// The presets the host can pick by name.
    #[serde(default)]
    pub rule_presets: Vec<String>,
}

/// The start-picking phase: the match's config (to draw its map), seconds left, and each
/// player's pick so far.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ServerMsg {
    /// The open public lobbies.
    Lobbies(Vec<LobbyInfo>),
    /// You are in this lobby; sent again whenever it changes.
    Lobby(LobbyView),
    /// You are no longer in a lobby.
    Left,
    /// The match began, or you are back in it ([`ClientMsg::Rejoin`]): you are player `player`
    /// (of `players`, named `names`). Ask for the feeds you want ([`ClientMsg::Watch`]); a
    /// client that builds the world itself does so from `config` (then watches
    /// [`Feed::Blocks`]). `token` gets this player back into the match if they drop out (keep it
    /// with the lobby code).
    Start { config: ConfigWire, players: u8, player: PlayerId, names: Vec<String>, token: String },
    /// Who is connected, by player number.
    Presence(Vec<bool>),
    /// Someone in the lobby or match said something. `player`: their number once the match runs.
    Chat { from: String, player: Option<PlayerId>, text: String },
    /// The host ended the match: leave the game for the lobby (a [`ServerMsg::Lobby`] follows).
    BackToLobby,
    /// [`ClientMsg::Rejoin`] didn't work (the match is over, or the token is wrong): forget it.
    RejoinFailed(String),
    /// What came of this player's actions (by sequence number), after the turn they ran in.
    Answers(Vec<Answer>),
    /// The answer to [`ClientMsg::Plan`] number `seq`.
    Planned { seq: u32, plan: Plan },
    /// The whole map as tiles (watching [`Feed::Tiles`]); the [`ServerMsg::Tiles`] after it apply
    /// on top.
    Map(vs_sim::tiles::Map),
    /// Tiles that changed in the last turn (watching [`Feed::Tiles`]).
    Tiles(vs_sim::tiles::TileChanges),
    /// The game as typed records (watching [`Feed::State`]): everything first (`full`), then
    /// what changed in each turn that changed something.
    State(Box<vs_sim::view::State>),
    /// Blocks set (watching [`Feed::Blocks`]): every block changed where the player sees first
    /// (`full`), then those changed in each turn that changed any they see.
    Blocks(Box<vs_sim::view::Blocks>),
    /// Answer with [`ClientMsg::Pong`] (the server measures each player's round trip).
    /// `rtt_ms`: this player's round trip.
    Ping { seq: u32, rtt_ms: u32 },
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

/// Messages to a client that asked for compression ([`ClientMsg::Hello`]'s `compress`) are
/// sent compressed from this size of JSON (bytes) up; smaller ones gain little.
pub const COMPRESS_FROM: usize = 512;
/// How hard [`deflate`] works (miniz levels 0 to 10). Measured on the stress test's records
/// (`cargo bot stress`, eight players with 500 workers each): level 6 made them 8.4× smaller
/// at 3× the CPU of level 3 (7.5×), the server's biggest cost after the game itself. Level 1
/// is faster still but sends a third more.
const DEFLATE_LEVEL: u8 = 3;

/// A message's JSON, compressed as a client that asked for it gets it: raw DEFLATE.
pub fn deflate(json: &str) -> Vec<u8> {
    Deflater::default().deflate(json)
}

/// Compresses message after message as [`deflate`] does, reusing its compressor: setting one
/// up (hundreds of kilobytes of tables) was a third of the time it took to compress a turn's
/// records. One per connection.
pub struct Deflater(miniz_oxide::deflate::core::CompressorOxide);

impl Default for Deflater {
    fn default() -> Self {
        use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
        Self(CompressorOxide::new(create_comp_flags_from_zip_params(DEFLATE_LEVEL.into(), 0, 0)))
    }
}

impl Deflater {
    /// `json`, compressed (raw DEFLATE, as [`deflate`]).
    pub fn deflate(&mut self, json: &str) -> Vec<u8> {
        use miniz_oxide::deflate::core::{TDEFLFlush, TDEFLStatus, compress};
        self.0.reset();
        let mut input = json.as_bytes();
        let mut out = vec![0; (input.len() / 2).max(64)];
        let mut at = 0;
        loop {
            let (status, read, wrote) = compress(&mut self.0, input, &mut out[at..], TDEFLFlush::Finish);
            at += wrote;
            match status {
                TDEFLStatus::Done => {
                    out.truncate(at);
                    return out;
                }
                TDEFLStatus::Okay => {
                    input = &input[read..];
                    if out.len() - at < 64 {
                        out.resize(out.len() * 2, 0);
                    }
                }
                _ => unreachable!("compressing to memory can't fail"),
            }
        }
    }
}

/// A compressed message's JSON (see [`deflate`]).
pub fn inflate(bytes: &[u8]) -> Result<String, String> {
    let raw = miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, MAX_INFLATED).map_err(|e| format!("bad compressed message: {e:?}"))?;
    String::from_utf8(raw).map_err(|e| format!("bad compressed message: {e}"))
}

/// The most a compressed message may hold (bytes of JSON).
const MAX_INFLATED: usize = 256 << 20;

/// The game version clients must match (save-format semver; see `vs_sim::save`).
pub fn version() -> String {
    vs_sim::save::VERSION.to_string()
}

/// The actions the local player gave since the last call, to send to the server. They never
/// go into the client's own game: the server runs them and the feeds show the result.
pub fn outgoing_actions(app: &mut App) -> Option<ClientMsg> {
    let actions = app.world.resource_mut::<ActionQueue>().drain();
    (!actions.is_empty()).then_some(ClientMsg::Actions(actions))
}

impl From<vs_sim::tiles::TileUpdate> for ServerMsg {
    fn from(t: vs_sim::tiles::TileUpdate) -> Self {
        match t {
            vs_sim::tiles::TileUpdate::Changes(c) => ServerMsg::Tiles(c),
            vs_sim::tiles::TileUpdate::Map(m) => ServerMsg::Map(*m),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reused_deflater_compresses_as_a_fresh_one() {
        let mut d = super::Deflater::default();
        let texts: Vec<String> = (0..6).map(|i| format!("{{\"moved\":[{}]}}", (0..i * 4000).map(|n| ((n * 7919 + i) % 251).to_string()).collect::<Vec<_>>().join(","))).collect();
        for t in texts.iter().chain(texts.iter().rev()) {
            let fresh = miniz_oxide::deflate::compress_to_vec(t.as_bytes(), super::DEFLATE_LEVEL);
            assert_eq!(d.deflate(t), fresh, "{} bytes", t.len());
            assert_eq!(super::inflate(&fresh).unwrap(), *t);
        }
    }

    use super::*;

    #[test]
    fn the_first_lobby_list_counts_as_a_change_even_when_it_is_empty() {
        let mut ui = LobbyUi::default();
        assert!(ui.apply(&ServerMsg::Lobbies(vec![])), "an empty first list still means \"connected\"");
        assert!(!ui.apply(&ServerMsg::Lobbies(vec![])), "the same list again changes nothing");
        assert!(ui.apply(&ServerMsg::Notice("no".into())));
        assert!(!ui.apply(&ServerMsg::Ping { seq: 1, rtt_ms: 0 }), "game messages aren't lobby state");
    }

    #[test]
    fn being_turned_away_for_an_old_copy_says_to_reload() {
        let mut ui = LobbyUi::default();
        assert!(ui.apply(&ServerMsg::Refused("game version 0.12.0, server runs 0.13.0".into())));
        assert!(ui.ready && ui.notice.contains("reload the page"), "{}", ui.notice);
    }
}
