//! Multiplayer: what clients and the server say to each other.
//!
//! The server runs every match: clients send the actions their player gives
//! ([`ClientMsg::Actions`], `vs_sim::actions`), the server runs them on its next turn (every [`TURN_MS`],
//! [`TURN_TICKS`] simulation ticks) and sends each client what changed ([`ServerMsg::Frame`]).
//! Clients only show the game; they never simulate it. Each action carries a sequence number
//! the client picks, and gets an answer under it ([`ServerMsg::Answers`]): done, or refused
//! and why. [`ClientMsg::Plan`] asks what an action would do without doing it.
//!
//! Catching up: a player who dropped out comes back with [`ClientMsg::Rejoin`] and the token
//! they were given at the start, and gets the game as it is now ([`ServerMsg::Resync`]: a save,
//! then a frame listing everything).
//!
//! The world as tiles (`vs_sim::tiles`) is a feed a client asks for ([`ClientMsg::Watch`]): the
//! whole map once ([`ServerMsg::Map`]), then the tiles that changed after each turn that changed
//! any ([`ServerMsg::Tiles`]).
//!
//! Likewise the game's state as typed records (`vs_sim::view`, [`Feed::State`]): what any client
//! needs to show the game, without linking the simulation.
//!
//! Messages are JSON text (easy to read in browser dev tools); frames are binary.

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
pub const PROTOCOL: u32 = 25;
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
/// lobby is a match: the server sends frames and the client sends its player's commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ClientMsg {
    /// First message after connecting. `protocol` must be the server's [`PROTOCOL`].
    /// `frames`: also send this client the game's binary frames ([`ServerMsg::Frame`]) and, on
    /// rejoining, a save ([`ServerMsg::Resync`]): only for a client that mirrors the simulation
    /// (ours), which then has to run the same build: `version` must be the server's
    /// [`version`]. Other clients leave both out and use the feeds ([`ClientMsg::Watch`]).
    Hello {
        protocol: u32,
        #[serde(default)]
        version: String,
        #[serde(default)]
        frames: bool,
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

/// What a client can ask to get as the match goes on, beyond the frames everyone gets. Feeds
/// belong to the connection: after rejoining, ask again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Feed {
    /// The world as tiles: a [`ServerMsg::Map`], then [`ServerMsg::Tiles`] as they change.
    Tiles,
    /// Units, buildings, vehicles, charges, the player's own state, job panel and events, as
    /// typed records (`vs_sim::view`): a full [`ServerMsg::State`], then one per turn with what
    /// changed.
    State,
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
    /// The match began: you are player `player` (of `players`, named `names`). A client that
    /// mirrors the simulation builds its world from `config` and frames follow; others ask for
    /// the feeds they want. `token` gets this player back into the match if they drop out (keep it with the
    /// lobby code).
    Start { config: ConfigWire, players: u8, player: PlayerId, names: Vec<String>, token: String },
    /// Back in a running match (only for a client that asked for frames, see
    /// [`ClientMsg::Hello`]): throw any game away and show this one (a save) as player
    /// `player`. A [`ServerMsg::Frame`] listing everything follows; frames before this message
    /// are for the game being thrown away. (Other clients just ask for their feeds again.)
    Resync { player: PlayerId, names: Vec<String>, snapshot: String },
    /// A match's frame (`vs_sim::replica::Frame`, encoded): what changed in the simulation's own
    /// data, for a client that mirrors it (only to clients that asked, see
    /// [`ClientMsg::Hello`]). Sent as a binary message, not JSON.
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

/// The game version clients must match (save-format semver; see `vs_sim::save`).
pub fn version() -> String {
    vs_sim::save::VERSION.to_string()
}

/// The actions the local player gave since the last call, to send to the server. They never
/// go into the client's own game: the server runs them and the frames show the result.
pub fn outgoing_actions(app: &mut App) -> Option<ClientMsg> {
    let actions = app.world.resource_mut::<ActionQueue>().drain();
    (!actions.is_empty()).then_some(ClientMsg::Actions(actions))
}

/// The game to continue with after a [`ServerMsg::Resync`]: the snapshot, played as `player`.
pub fn resync_app(snapshot: &str, player: PlayerId, names: Vec<String>) -> Result<App, String> {
    let mut app = vs_sim::save::load_json(snapshot)?;
    vs_sim::players::set_local(&mut app.world, vs_sim::players::PlayerId(player));
    app.world.insert_resource(vs_sim::players::PlayerNames(names));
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
        assert!(!ui.apply(&ServerMsg::Ping { seq: 1, rtt_ms: 0 }), "game messages aren't lobby state");
    }

    #[test]
    fn being_turned_away_for_an_old_copy_says_to_reload() {
        let mut ui = LobbyUi::default();
        assert!(ui.apply(&ServerMsg::Refused("game version 0.12.0, server runs 0.13.0".into())));
        assert!(ui.ready && ui.notice.contains("reload the page"), "{}", ui.notice);
    }
}
