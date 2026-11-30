//! One game's lobby and turn clock, with no networking: the socket layer feeds it messages
//! and sends what it returns. Kept pure so it's easy to test.

use std::collections::BTreeMap;

use vs_game::commands::PlayerCommand;
use vs_game::maps::ConfigWire;
use vs_net_protocol::{ClientMsg, PROTOCOL, PlayerId, ServerMsg, TURN_TICKS};

/// Who a message goes to.
#[derive(Debug, Clone, PartialEq)]
pub enum To {
    One(PlayerId),
    All,
}

pub struct Room {
    needed: u8,
    config: ConfigWire,
    /// The first player to join picks how the match is won (unless the host fixed it).
    host_picks: bool,
    /// The config before anyone picked (a new game after everyone left starts from it).
    base: ConfigWire,
    /// Connected players, in join order.
    players: Vec<PlayerId>,
    started: bool,
    turn: u32,
    /// Commands for the next turn, in arrival order.
    pending: Vec<(PlayerId, PlayerCommand)>,
    /// Reported hashes per tick, until everyone connected has reported.
    hashes: BTreeMap<u64, Vec<(PlayerId, u64)>>,
    /// Ticks whose hashes everyone agreed on.
    pub agreed: u64,
    pub desyncs: Vec<u64>,
}

impl Room {
    /// A room for `needed` players. `host_picks`: the first to join chooses the match mode.
    pub fn new(needed: u8, config: ConfigWire, host_picks: bool) -> Self {
        Self {
            needed: needed.max(1),
            host_picks,
            base: config.clone(),
            config,
            players: Vec::new(),
            started: false,
            turn: 0,
            pending: Vec::new(),
            hashes: BTreeMap::new(),
            agreed: 0,
            desyncs: Vec::new(),
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn players(&self) -> &[PlayerId] {
        &self.players
    }

    /// A new connection said hello. Returns its id (or why it was refused) and messages.
    pub fn join(&mut self, hello: &ClientMsg) -> (Result<PlayerId, String>, Vec<(To, ServerMsg)>) {
        let refuse = |why: String| (Err(why.clone()), vec![]);
        match hello {
            ClientMsg::Hello { protocol, version, .. } => {
                if *protocol != PROTOCOL {
                    return refuse(format!("protocol {protocol}, server speaks {PROTOCOL}"));
                }
                if *version != vs_net_protocol::version() {
                    return refuse(format!("game version {version}, server runs {}", vs_net_protocol::version()));
                }
            }
            _ => return refuse("expected Hello".into()),
        }
        if self.started {
            return refuse("game already running (joining mid-game comes later)".into());
        }
        // The lowest free number: when the game starts, players are 0, 1, 2, … with no gaps.
        let id = (0..=u8::MAX).find(|i| !self.players.contains(i)).unwrap_or(u8::MAX);
        // The host (the first to join) picks how the match is won.
        if let ClientMsg::Hello { mode: Some(mode), .. } = hello
            && self.players.is_empty()
            && self.host_picks
        {
            self.config.mode = *mode;
        }
        self.players.push(id);
        let connected = self.players.len() as u8;
        let mut out = vec![(To::One(id), ServerMsg::Welcome { player: id, connected, needed: self.needed }), (To::All, ServerMsg::Lobby { connected, needed: self.needed })];
        if connected >= self.needed {
            self.started = true;
            // A keep each: the map (unless the host chose one) grows with the number of players.
            let mut config = self.config.clone();
            config.players = connected;
            if config.world == vs_game::maps::WorldSettings::default() {
                config.world = vs_game::maps::WorldSettings::for_players(connected);
            }
            out.push((To::All, ServerMsg::Start { config, players: connected, turn_ticks: TURN_TICKS }));
        }
        (Ok(id), out)
    }

    /// A player disconnected. The game goes on without them; when everyone has gone, the
    /// room resets for a new game.
    pub fn leave(&mut self, id: PlayerId) -> Vec<(To, ServerMsg)> {
        self.players.retain(|p| *p != id);
        if self.players.is_empty() {
            *self = Room::new(self.needed, self.base.clone(), self.host_picks);
            return vec![];
        }
        if !self.started {
            return vec![(To::All, ServerMsg::Lobby { connected: self.players.len() as u8, needed: self.needed })];
        }
        vec![]
    }

    pub fn message(&mut self, from: PlayerId, msg: ClientMsg) -> Vec<(To, ServerMsg)> {
        match msg {
            ClientMsg::Commands(cmds) if self.started => {
                self.pending.extend(cmds.into_iter().map(|c| (from, c)));
                vec![]
            }
            ClientMsg::Hash { tick, hash } if tick > self.agreed => {
                let reports = self.hashes.entry(tick).or_default();
                if !reports.iter().any(|(p, _)| *p == from) {
                    reports.push((from, hash));
                }
                self.check_hashes()
            }
            _ => vec![],
        }
    }

    /// Ticks everyone connected has reported on: agree, or announce a desync.
    fn check_hashes(&mut self) -> Vec<(To, ServerMsg)> {
        let mut out = Vec::new();
        let players = self.players.clone();
        let ready: Vec<u64> = self.hashes.iter().filter(|(_, r)| players.iter().all(|p| r.iter().any(|(q, _)| q == p))).map(|(t, _)| *t).collect();
        for tick in ready {
            let reports = self.hashes.remove(&tick).unwrap_or_default();
            let first = reports.first().map(|r| r.1);
            if reports.iter().all(|r| Some(r.1) == first) {
                self.agreed = self.agreed.max(tick);
            } else {
                log::warn!("desync at tick {tick}: {reports:?}");
                self.desyncs.push(tick);
                out.push((To::All, ServerMsg::Desync { tick, hashes: reports }));
            }
        }
        out
    }

    /// The clock ticked: emit the next turn (once the game has started).
    pub fn next_turn(&mut self) -> Option<ServerMsg> {
        if !self.started {
            return None;
        }
        let msg = ServerMsg::Turn { n: self.turn, cmds: std::mem::take(&mut self.pending) };
        self.turn += 1;
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> ClientMsg {
        ClientMsg::Hello { protocol: PROTOCOL, version: vs_net_protocol::version(), mode: None }
    }

    #[test]
    fn starts_when_full_and_spots_desyncs() {
        let mut room = Room::new(2, (&vs_game::maps::GameConfig::default()).into(), true);
        let (a, _) = room.join(&hello());
        assert!(!room.started() && room.next_turn().is_none(), "waits in the lobby");
        let (b, out) = room.join(&hello());
        let (a, b) = (a.unwrap(), b.unwrap());
        assert!(room.started() && out.iter().any(|(_, m)| matches!(m, ServerMsg::Start { .. })));
        assert!(room.join(&hello()).0.is_err(), "full once started");

        room.message(a, ClientMsg::Commands(vec![PlayerCommand::TrainWorker]));
        let Some(ServerMsg::Turn { n: 0, cmds }) = room.next_turn() else { panic!() };
        assert_eq!(cmds, vec![(a, PlayerCommand::TrainWorker)]);

        assert!(room.message(a, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty());
        assert!(room.message(b, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty(), "agree");
        assert_eq!(room.agreed, 30);
        room.message(a, ClientMsg::Hash { tick: 60, hash: 1 });
        let out = room.message(b, ClientMsg::Hash { tick: 60, hash: 2 });
        assert!(matches!(out.as_slice(), [(To::All, ServerMsg::Desync { tick: 60, .. })]));

        // Everyone gone: a fresh lobby.
        room.leave(a);
        room.leave(b);
        assert!(!room.started());
    }

    #[test]
    fn the_first_to_join_picks_the_mode_and_a_world_for_the_players() {
        use vs_game::maps::{MatchMode, WorldSettings};
        let with = |mode| ClientMsg::Hello { protocol: PROTOCOL, version: vs_net_protocol::version(), mode: Some(mode) };
        let start_of = |out: Vec<(To, ServerMsg)>| out.into_iter().find_map(|(_, m)| if let ServerMsg::Start { config, .. } = m { Some(config) } else { None });
        let mut room = Room::new(3, (&vs_game::maps::GameConfig::default()).into(), true);
        let _ = room.join(&with(MatchMode::Coop { waves: 10 }));
        let _ = room.join(&with(MatchMode::Survival));
        let config = start_of(room.join(&hello()).1).expect("started");
        assert_eq!(config.mode, MatchMode::Coop { waves: 10 }, "the host's choice; later ones don't count");
        assert_eq!((config.players, config.world), (3, WorldSettings::for_players(3)));
        // A server started with a fixed mode keeps it.
        let fixed = vs_game::maps::GameConfig { mode: MatchMode::LastKeepStanding, ..Default::default() };
        let mut room = Room::new(1, (&fixed).into(), false);
        let config = start_of(room.join(&with(MatchMode::Survival)).1).expect("started");
        assert_eq!(config.mode, MatchMode::LastKeepStanding);
    }
}
