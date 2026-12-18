//! Every lobby on the server and who is in which. Like `Room`, pure: connections come in as
//! numbers and go out as addressed messages, so the whole flow is testable without sockets.

use std::collections::BTreeMap;

use vs_sim::maps::ConfigWire;
use vs_net_protocol::{ClientMsg, LobbyInfo, ServerMsg};

use crate::room::{ConnId, Out, Room};

/// No 0/O or 1/I/L: codes get read out loud and typed in.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 4;

pub struct Lobbies {
    rooms: BTreeMap<String, Room>,
    /// The lobby (by code) each connection is in.
    in_room: BTreeMap<ConnId, String>,
    /// The server's map, enemies and so on; each lobby's host chooses only how it's won.
    base: ConfigWire,
    max_lobbies: usize,
    rng: u64,
    /// Milliseconds a turn takes (the server's clock).
    pub turn_ms: u64,
    /// Where the matches' threads send their output.
    pub sim_sink: Option<crate::sim::SimSink>,
}

impl Lobbies {
    pub fn new(base: ConfigWire, max_lobbies: usize, seed: u64) -> Self {
        Self { rooms: BTreeMap::new(), in_room: BTreeMap::new(), base, max_lobbies, rng: seed | 1, turn_ms: vs_net_protocol::TURN_MS, sim_sink: None }
    }

    pub fn len(&self) -> usize {
        self.rooms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rooms.is_empty()
    }

    /// The open public lobbies, oldest code first.
    pub fn list(&self) -> Vec<LobbyInfo> {
        self.rooms.values().filter(|r| r.listed()).map(Room::info).collect()
    }

    fn new_code(&mut self) -> String {
        loop {
            let code: String = (0..CODE_LEN)
                .map(|_| {
                    // xorshift64: codes only need to be hard to guess by accident.
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 7;
                    self.rng ^= self.rng << 17;
                    CODE_ALPHABET[(self.rng >> 32) as usize % CODE_ALPHABET.len()] as char
                })
                .collect();
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// A rejoin token: 24 characters from the code alphabet (about 118 bits), drawn from a
    /// generator seeded with the server's start time and mixed with the clock at each draw.
    fn new_token(rng: &mut u64) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        *rng ^= nanos.rotate_left(17);
        (0..24)
            .map(|_| {
                *rng ^= *rng << 13;
                *rng ^= *rng >> 7;
                *rng ^= *rng << 17;
                CODE_ALPHABET[(*rng >> 32) as usize % CODE_ALPHABET.len()] as char
            })
            .collect()
    }

    fn notice(conn: ConnId, why: impl Into<String>) -> Vec<Out> {
        vec![Out::one(conn, ServerMsg::Notice(why.into()))]
    }

    /// A message from a connection that has said hello.
    pub fn handle(&mut self, conn: ConnId, msg: ClientMsg) -> Vec<Out> {
        match msg {
            ClientMsg::Hello { .. } => vec![],
            ClientMsg::ListLobbies => vec![Out::one(conn, ServerMsg::Lobbies(self.list()))],
            ClientMsg::CreateLobby { name, player, max_players, mode, private } => {
                if self.in_room.contains_key(&conn) {
                    return Self::notice(conn, "you are already in a lobby");
                }
                if self.rooms.len() >= self.max_lobbies {
                    return Self::notice(conn, "the server has no room for another lobby right now");
                }
                let code = self.new_code();
                let mut room = Room::new(code.clone(), (conn, &player), &name, max_players, mode, private, &self.base);
                room.turn_ms = self.turn_ms;
                room.sim_sink = self.sim_sink.clone();
                let out = room.announce();
                log::info!("lobby {code} opened ({} open)", self.rooms.len() + 1);
                self.rooms.insert(code.clone(), room);
                self.in_room.insert(conn, code);
                out
            }
            ClientMsg::JoinLobby { code, player } => {
                if self.in_room.contains_key(&conn) {
                    return Self::notice(conn, "you are already in a lobby");
                }
                let code = code.trim().to_uppercase();
                let Some(room) = self.rooms.get_mut(&code) else { return Self::notice(conn, format!("no lobby with the code {code}")) };
                match room.join(conn, &player) {
                    Ok(out) => {
                        self.in_room.insert(conn, code);
                        out
                    }
                    Err(why) => Self::notice(conn, why),
                }
            }
            ClientMsg::LeaveLobby => self.leave(conn, true),
            ClientMsg::StartGame => {
                let Some(room) = self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) else { return Self::notice(conn, "you are not in a lobby") };
                let rng = &mut self.rng;
                match room.start(conn, &mut || Self::new_token(rng)) {
                    Ok(out) => {
                        let players = out.iter().filter(|o| matches!(o.msg, ServerMsg::Start { .. })).count();
                        if players > 0 {
                            log::info!("lobby {} started with {players} player(s)", room.code);
                        }
                        out
                    }
                    Err(why) => Self::notice(conn, why),
                }
            }
            ClientMsg::LobbySettings { map, difficulty, creative, pick_starts, fog, custom_map, start } => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room
                    .settings(conn, map, difficulty, creative, pick_starts, fog)
                    .and_then(|_| room.more_settings(conn, custom_map, start))
                    .unwrap_or_else(|why| Self::notice(conn, why)),
                None => Self::notice(conn, "you are not in a lobby"),
            },
            ClientMsg::LobbyRules(choice) => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room.set_rules(conn, choice).unwrap_or_else(|why| Self::notice(conn, why)),
                None => Self::notice(conn, "you are not in a lobby"),
            },
            ClientMsg::PickStart(at) => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room.pick(conn, at).unwrap_or_else(|why| Self::notice(conn, why)),
                None => Self::notice(conn, "you are not in a lobby"),
            },
            ClientMsg::EndMatch => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room.end_match(conn).unwrap_or_else(|why| Self::notice(conn, why)),
                None => Self::notice(conn, "you are not in a lobby"),
            },
            ClientMsg::SetTeam(team) => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room.set_team(conn, team).unwrap_or_else(|why| Self::notice(conn, why)),
                None => Self::notice(conn, "you are not in a lobby"),
            },
            ClientMsg::Chat(text) => match self.in_room.get(&conn).and_then(|c| self.rooms.get(c)) {
                Some(room) => room.chat(conn, &text),
                None => Self::notice(conn, "join a lobby to chat"),
            },
            ClientMsg::Rejoin { code, token } => {
                if self.in_room.contains_key(&conn) {
                    return Self::notice(conn, "you are already in a lobby");
                }
                let code = code.trim().to_uppercase();
                let Some(room) = self.rooms.get_mut(&code) else { return vec![Out::one(conn, ServerMsg::RejoinFailed("that game is over".into()))] };
                match room.rejoin(conn, &token) {
                    Ok(out) => {
                        self.in_room.insert(conn, code);
                        out
                    }
                    Err(why) => vec![Out::one(conn, ServerMsg::RejoinFailed(why))],
                }
            }
            msg @ (ClientMsg::Actions(_) | ClientMsg::Plan { .. } | ClientMsg::Watch(_) | ClientMsg::Unwatch(_) | ClientMsg::Pong(_)) => match self.in_room.get(&conn).and_then(|c| self.rooms.get_mut(c)) {
                Some(room) => room.message(conn, msg),
                None => vec![],
            },
        }
    }

    /// The connection is gone.
    pub fn disconnect(&mut self, conn: ConnId) -> Vec<Out> {
        self.leave(conn, false)
    }

    fn leave(&mut self, conn: ConnId, tell: bool) -> Vec<Out> {
        let Some(code) = self.in_room.remove(&conn) else { return vec![] };
        let Some(room) = self.rooms.get_mut(&code) else { return vec![] };
        let mut out = room.leave(conn);
        if room.is_empty() {
            self.rooms.remove(&code);
            log::info!("lobby {code} closed ({} open)", self.rooms.len());
        }
        if tell {
            out.push(Out::one(conn, ServerMsg::Left));
        }
        out
    }

    /// The turn clock ticked: the next turn of every running match.
    /// Output from a server-run match's thread.
    pub fn sim_out(&mut self, code: &str, out: crate::sim::SimOut) -> Vec<Out> {
        self.rooms.get_mut(code).map(|r| r.sim_out(out)).unwrap_or_default()
    }

    pub fn tick(&mut self) -> Vec<Out> {
        self.rooms
            .values_mut()
            .flat_map(|r| {
                let mut out = r.clock();
                r.next_turn();
                out.extend(r.pings());
                out
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use vs_sim::maps::MatchMode;

    use super::*;

    fn lobbies(max: usize) -> Lobbies {
        Lobbies::new((&vs_sim::maps::GameConfig::default()).into(), max, 42)
    }

    fn create(l: &mut Lobbies, conn: ConnId, private: bool, mode: MatchMode) -> String {
        let out = l.handle(conn, ClientMsg::CreateLobby { name: String::new(), player: format!("P{conn}"), max_players: 4, mode, private });
        let [Out { msg: ServerMsg::Lobby(view), .. }] = out.as_slice() else { panic!("{out:?}") };
        view.code.clone()
    }

    fn join(l: &mut Lobbies, conn: ConnId, code: &str) -> Vec<Out> {
        l.handle(conn, ClientMsg::JoinLobby { code: code.into(), player: format!("P{conn}") })
    }

    fn notice(out: &[Out]) -> Option<&str> {
        out.iter().find_map(|o| if let ServerMsg::Notice(n) = &o.msg { Some(n.as_str()) } else { None })
    }

    #[test]
    fn create_list_join_and_start() {
        let mut l = lobbies(8);
        assert!(matches!(l.handle(9, ClientMsg::ListLobbies).as_slice(), [Out { msg: ServerMsg::Lobbies(v), .. }] if v.is_empty()));
        let code = create(&mut l, 1, false, MatchMode::Coop { waves: 10 });
        assert_eq!(code.len(), CODE_LEN);
        let ServerMsg::Lobbies(list) = l.handle(9, ClientMsg::ListLobbies).remove(0).msg else { panic!() };
        assert_eq!((list.len(), list[0].code.as_str(), list[0].host.as_str(), list[0].players), (1, code.as_str(), "P1", 1));

        // Codes are typed by people: case and spaces don't matter.
        let out = join(&mut l, 2, &format!(" {} ", code.to_lowercase()));
        assert_eq!(out.len(), 2, "both players see the lobby change");
        assert!(notice(&join(&mut l, 2, &code)).unwrap().contains("already"), "one lobby at a time");
        assert!(notice(&join(&mut l, 3, "ZZZZ")).unwrap().contains("no lobby"));

        assert!(notice(&l.handle(2, ClientMsg::StartGame)).unwrap().contains("host"));
        let out = l.handle(1, ClientMsg::StartGame);
        assert_eq!(out.iter().filter(|o| matches!(o.msg, ServerMsg::Start { .. })).count(), 2);
        // A running match leaves the list.
        let ServerMsg::Lobbies(list) = l.handle(9, ClientMsg::ListLobbies).remove(0).msg else { panic!() };
        assert!(list.is_empty());
        assert!(notice(&join(&mut l, 3, &code)).unwrap().contains("started"));
    }

    #[test]
    fn private_lobbies_are_joinable_but_not_listed() {
        let mut l = lobbies(8);
        let code = create(&mut l, 1, true, MatchMode::Survival);
        let ServerMsg::Lobbies(list) = l.handle(9, ClientMsg::ListLobbies).remove(0).msg else { panic!() };
        assert!(list.is_empty());
        assert!(notice(&join(&mut l, 2, &code)).is_none());
    }

    #[test]
    fn a_lobby_closes_when_everyone_has_left_and_there_is_a_limit() {
        let mut l = lobbies(2);
        let a = create(&mut l, 1, false, MatchMode::Survival);
        let b = create(&mut l, 2, false, MatchMode::Survival);
        assert_ne!(a, b);
        assert!(notice(&l.handle(3, ClientMsg::CreateLobby { name: "x".into(), player: "p".into(), max_players: 2, mode: MatchMode::Survival, private: false })).unwrap().contains("no room"));
        assert!(notice(&l.handle(1, ClientMsg::CreateLobby { name: "x".into(), player: "p".into(), max_players: 2, mode: MatchMode::Survival, private: false })).unwrap().contains("already"));
        join(&mut l, 4, &a);
        let out = l.handle(1, ClientMsg::LeaveLobby);
        assert!(out.iter().any(|o| o.msg == ServerMsg::Left && o.to == [1]) && out.iter().any(|o| matches!(o.msg, ServerMsg::Lobby(_)) && o.to == [4]));
        assert_eq!(l.len(), 2, "player 4 is still in it");
        l.disconnect(4);
        l.disconnect(2);
        assert!(l.is_empty());
        // A freed place can be used again.
        create(&mut l, 5, false, MatchMode::Survival);
    }

    #[test]
    fn messages_from_outside_a_match_do_nothing() {
        let mut l = lobbies(2);
        assert!(l.handle(1, ClientMsg::Actions(vec![])).is_empty());
        assert!(notice(&l.handle(1, ClientMsg::StartGame)).unwrap().contains("not in a lobby"));
        assert!(l.handle(1, ClientMsg::LeaveLobby).is_empty());
    }
}
