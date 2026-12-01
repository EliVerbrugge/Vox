//! One lobby, which becomes one lockstep match when its host starts it. No networking: the
//! socket layer feeds it messages and sends what it returns. Kept pure so it's easy to test.

use std::collections::BTreeMap;

use vs_game::commands::PlayerCommand;
use vs_game::maps::{ConfigWire, MatchMode};
use vs_net_protocol::{ClientMsg, LobbyInfo, LobbyView, MAX_PLAYERS, PlayerId, ServerMsg, TURN_TICKS, min_players};

/// One connection, as the server numbers them.
pub type ConnId = u64;

/// A message for some connections. Built by the rooms, delivered by the socket layer (which
/// encodes each message once).
#[derive(Debug, Clone, PartialEq)]
pub struct Out {
    pub to: Vec<ConnId>,
    pub msg: ServerMsg,
}

impl Out {
    pub fn one(to: ConnId, msg: ServerMsg) -> Self {
        Self { to: vec![to], msg }
    }
}

struct Member {
    conn: ConnId,
    name: String,
    /// False once they've left a running match (their number stays theirs).
    present: bool,
}

pub struct Room {
    pub code: String,
    name: String,
    private: bool,
    max_players: u8,
    /// How the match is won is the host's choice; the map and enemies are the server's.
    config: ConfigWire,
    /// In join order. Before the start the first is the host, so when the host leaves the next
    /// player takes over. After the start the order is the players' numbers.
    members: Vec<Member>,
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

/// A name without control characters, at most `MAX_NAME` long; `fallback` if nothing is left.
pub fn clean_name(raw: &str, fallback: &str) -> String {
    let name: String = raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(vs_net_protocol::MAX_NAME).collect();
    let name = name.trim();
    if name.is_empty() { fallback.to_string() } else { name.to_string() }
}

impl Room {
    /// A lobby opened by `host`. `base` is the server's config; `mode` and the player cap are
    /// the host's.
    pub fn new(code: String, host: (ConnId, &str), name: &str, max_players: u8, mode: MatchMode, private: bool, base: &ConfigWire) -> Self {
        let host_name = clean_name(host.1, "Player");
        let mut config = base.clone();
        config.mode = mode;
        Self {
            code,
            name: clean_name(name, &format!("{host_name}'s game")),
            private,
            max_players: max_players.clamp(min_players(mode), MAX_PLAYERS),
            config,
            members: vec![Member { conn: host.0, name: host_name, present: true }],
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

    /// Nobody is connected to it any more.
    pub fn is_empty(&self) -> bool {
        !self.members.iter().any(|m| m.present)
    }

    /// Everyone connected, in join order.
    pub fn conns(&self) -> Vec<ConnId> {
        self.members.iter().filter(|m| m.present).map(|m| m.conn).collect()
    }

    /// Listed for browsing: public and not yet started.
    pub fn listed(&self) -> bool {
        !self.private && !self.started
    }

    pub fn info(&self) -> LobbyInfo {
        LobbyInfo { code: self.code.clone(), name: self.name.clone(), host: self.members[0].name.clone(), players: self.members.len() as u8, max_players: self.max_players, mode: self.config.mode }
    }

    fn view(&self, you: usize) -> LobbyView {
        LobbyView {
            code: self.code.clone(),
            name: self.name.clone(),
            private: self.private,
            mode: self.config.mode,
            max_players: self.max_players,
            players: self.members.iter().map(|m| m.name.clone()).collect(),
            you: you as u8,
            min_to_start: min_players(self.config.mode),
        }
    }

    /// Everyone in the lobby gets the lobby as they see it.
    pub fn announce(&self) -> Vec<Out> {
        self.members.iter().enumerate().filter(|(_, m)| m.present).map(|(i, m)| Out::one(m.conn, ServerMsg::Lobby(self.view(i)))).collect()
    }

    /// A player joins the lobby. Fails if it's full or the match is already running.
    pub fn join(&mut self, conn: ConnId, name: &str) -> Result<Vec<Out>, String> {
        if self.started {
            return Err("that game has already started (joining mid-game comes later)".into());
        }
        if self.members.len() >= self.max_players as usize {
            return Err("that lobby is full".into());
        }
        self.members.push(Member { conn, name: clean_name(name, "Player"), present: true });
        Ok(self.announce())
    }

    /// A player leaves (or disconnects). Before the start the lobby closes up around them and
    /// the next player hosts; a running match goes on without them.
    pub fn leave(&mut self, conn: ConnId) -> Vec<Out> {
        if self.started {
            if let Some(m) = self.members.iter_mut().find(|m| m.conn == conn) {
                m.present = false;
            }
            // Their hash no longer holds up the comparison.
            self.check_hashes()
        } else {
            self.members.retain(|m| m.conn != conn);
            if self.members.is_empty() { Vec::new() } else { self.announce() }
        }
    }

    /// The host starts the match with whoever is in the lobby.
    pub fn start(&mut self, conn: ConnId) -> Result<Vec<Out>, String> {
        if self.started {
            return Err("the game has already started".into());
        }
        if self.members.first().map(|m| m.conn) != Some(conn) {
            return Err("only the host can start the game".into());
        }
        let players = self.members.len() as u8;
        let need = min_players(self.config.mode);
        if players < need {
            return Err(format!("{} needs at least {need} players", self.config.mode.label()));
        }
        self.started = true;
        // A keep each: the map (unless the server was given one) grows with the players.
        let mut config = self.config.clone();
        config.players = players;
        if config.world == vs_game::maps::WorldSettings::default() {
            config.world = vs_game::maps::WorldSettings::for_players(players);
        }
        let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
        Ok(self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| Out::one(m.conn, ServerMsg::Start { config: config.clone(), players, player: i as PlayerId, turn_ticks: TURN_TICKS, names: names.clone() }))
            .collect())
    }

    fn seat(&self, conn: ConnId) -> Option<PlayerId> {
        self.members.iter().position(|m| m.conn == conn && m.present).map(|i| i as PlayerId)
    }

    /// Commands and hashes from a player in the running match.
    pub fn message(&mut self, from: ConnId, msg: ClientMsg) -> Vec<Out> {
        let Some(from) = self.seat(from).filter(|_| self.started) else { return vec![] };
        match msg {
            ClientMsg::Commands(cmds) => {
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
    fn check_hashes(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        let players: Vec<PlayerId> = self.members.iter().enumerate().filter(|(_, m)| m.present).map(|(i, _)| i as PlayerId).collect();
        if players.is_empty() {
            return out;
        }
        let ready: Vec<u64> = self.hashes.iter().filter(|(_, r)| players.iter().all(|p| r.iter().any(|(q, _)| q == p))).map(|(t, _)| *t).collect();
        for tick in ready {
            let reports = self.hashes.remove(&tick).unwrap_or_default();
            let first = reports.first().map(|r| r.1);
            if reports.iter().all(|r| Some(r.1) == first) {
                self.agreed = self.agreed.max(tick);
            } else {
                log::warn!("desync in {} at tick {tick}: {reports:?}", self.code);
                self.desyncs.push(tick);
                out.push(Out { to: self.conns(), msg: ServerMsg::Desync { tick, hashes: reports } });
            }
        }
        out
    }

    /// The clock ticked: the next turn for everyone (once the match has started).
    pub fn next_turn(&mut self) -> Option<Out> {
        if !self.started {
            return None;
        }
        let msg = ServerMsg::Turn { n: self.turn, cmds: std::mem::take(&mut self.pending) };
        self.turn += 1;
        Some(Out { to: self.conns(), msg })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> ConfigWire {
        (&vs_game::maps::GameConfig::default()).into()
    }

    fn room(max: u8, mode: MatchMode) -> Room {
        Room::new("ABCD".into(), (1, "Host"), "", max, mode, false, &base())
    }

    fn seats(out: &[Out]) -> Vec<(ConnId, PlayerId, ConfigWire)> {
        out.iter().filter_map(|o| if let ServerMsg::Start { config, player, .. } = &o.msg { Some((o.to[0], *player, config.clone())) } else { None }).collect()
    }

    #[test]
    fn the_host_starts_when_ready_and_everyone_gets_their_own_number() {
        let mut room = room(4, MatchMode::Coop { waves: 10 });
        assert!(room.next_turn().is_none(), "waits in the lobby");
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        assert!(room.start(2).is_err(), "only the host starts");
        let seats = seats(&room.start(1).unwrap());
        assert_eq!(seats.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(1, 0), (2, 1), (3, 2)]);
        let config = &seats[0].2;
        assert_eq!((config.players, config.mode, config.world), (3, MatchMode::Coop { waves: 10 }, vs_game::maps::WorldSettings::for_players(3)));
        assert!(room.join(4, "Late").is_err(), "no joining mid-game");
        assert!(room.start(1).is_err(), "only once");
    }

    #[test]
    fn a_versus_match_needs_two_players_and_a_lobby_fills_up() {
        let mut room = room(2, MatchMode::LastKeepStanding);
        assert!(room.start(1).unwrap_err().contains("at least 2"));
        room.join(2, "Bea").unwrap();
        assert!(room.join(3, "Cy").unwrap_err().contains("full"));
        assert!(room.start(1).is_ok());
        // The cap is at least the fewest players a match can start with, and at most the most.
        assert_eq!(Room::new("X".into(), (1, "a"), "", 1, MatchMode::LastKeepStanding, false, &base()).info().max_players, 2);
        assert_eq!(Room::new("X".into(), (1, "a"), "", 200, MatchMode::Survival, false, &base()).info().max_players, MAX_PLAYERS);
    }

    #[test]
    fn when_the_host_leaves_the_next_player_hosts_and_numbers_stay_gap_free() {
        let mut room = room(4, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        assert_eq!(room.leave(1).len(), 2, "the others hear about it");
        assert!(room.start(1).is_err());
        let seats = seats(&room.start(2).unwrap());
        assert_eq!(seats.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(2, 0), (3, 1)], "no gap where the old host was");
        room.leave(2);
        assert!(!room.is_empty());
        room.leave(3);
        assert!(room.is_empty());
    }

    #[test]
    fn commands_turns_and_hashes() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.message(1, ClientMsg::Commands(vec![PlayerCommand::TrainWorker]));
        assert!(room.next_turn().is_none(), "not before the start");
        room.start(1).unwrap();
        room.message(2, ClientMsg::Commands(vec![PlayerCommand::TrainWorker]));
        let Some(Out { to, msg: ServerMsg::Turn { n: 0, cmds } }) = room.next_turn() else { panic!() };
        // Sent as player 1 (their number in the match), not as connection 2.
        assert_eq!((to, cmds), (vec![1, 2], vec![(1, PlayerCommand::TrainWorker)]));

        assert!(room.message(1, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty());
        assert!(room.message(2, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty(), "agree");
        assert_eq!(room.agreed, 30);
        room.message(1, ClientMsg::Hash { tick: 60, hash: 1 });
        let out = room.message(2, ClientMsg::Hash { tick: 60, hash: 2 });
        assert!(matches!(out.as_slice(), [Out { msg: ServerMsg::Desync { tick: 60, .. }, .. }]));

        // Someone leaving a running match doesn't hold up the comparison of the rest.
        room.message(1, ClientMsg::Hash { tick: 90, hash: 5 });
        room.leave(2);
        assert_eq!(room.agreed, 90);
        assert_eq!(room.next_turn().unwrap().to, vec![1], "turns only go to who's still here");
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Eli\n\u{7}  ", "Player"), "Eli");
        assert_eq!(clean_name("   ", "Player"), "Player");
        assert_eq!(clean_name(&"x".repeat(100), "Player").chars().count(), vs_net_protocol::MAX_NAME);
    }
}
