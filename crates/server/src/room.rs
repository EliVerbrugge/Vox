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
    /// Gets them back into the running match ([`ClientMsg::Rejoin`]); handed out at the start.
    token: String,
    /// Back, but waiting for the snapshot that catches them up: they can't supply one.
    catching_up: bool,
    /// Their team in a last-keep-standing match (0: alone).
    team: u8,
    /// The ping awaiting their answer: its number and when it went.
    ping: Option<(u32, std::time::Instant)>,
    /// Their round trip (ms, smoothed).
    rtt: Option<f32>,
}

/// How many times a match mends a desync from a snapshot before it stops trying (a desync that
/// keeps coming back is a bug that a snapshot won't fix).
const MAX_DESYNC_RESYNCS: u32 = 3;
/// Most turns of order delay (about half a second at 66 ms a turn): connections slower than
/// this get their orders in late rather than slowing everyone's.
pub const MAX_DELAY: u32 = 8;
/// Margin on the slowest round trip for jitter (ms).
const JITTER_MS: f32 = 40.0;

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
    /// Commands by the turn they're to run in, each in arrival order.
    scheduled: BTreeMap<u32, Vec<(PlayerId, PlayerCommand)>>,
    /// Milliseconds a turn takes (the server's clock).
    pub turn_ms: u64,
    /// Turns ahead clients schedule their orders: the slowest present player's round trip.
    pub delay: u32,
    ping_seq: u32,
    /// Reported hashes per tick, until everyone connected has reported.
    hashes: BTreeMap<u64, Vec<(PlayerId, u64)>>,
    /// Ticks whose hashes everyone agreed on.
    pub agreed: u64,
    pub desyncs: Vec<u64>,
    /// Every turn sent since the last snapshot, to replay after it.
    log: crate::room::TurnLog,
    /// Waiting for a snapshot from this connection.
    snapshot_from: Option<ConnId>,
    /// Desyncs mended from a snapshot so far.
    desync_resyncs: u32,
    /// Most turns kept in `log` (how far back a snapshot can be caught up from).
    pub log_cap: usize,
    /// The host's choices: map preset, difficulty preset (`None`: the server's), no enemies.
    map: Option<u8>,
    difficulty: Option<u8>,
    creative: bool,
    /// Players pick their starts before the match (else the sites are dealt at random).
    pick_starts: bool,
    /// The host's own map (name, digits) instead of a preset.
    custom_map: Option<(String, String)>,
    /// What everyone starts with.
    start: vs_game::maps::StartSettings,
    /// Picking now: the match's config, turns of the clock left, each player's pick.
    picking: Option<(ConfigWire, u32, Vec<Option<[i32; 2]>>)>,
    /// The server simulates the match (else the clients do, in lockstep).
    pub server_run: bool,
    /// Where a server-run match's thread sends its frames.
    pub sim_sink: Option<crate::sim::SimSink>,
    /// The running server-run match.
    sim: Option<crate::sim::SimHandle>,
}

pub type TurnLog = vs_net_protocol::Turns;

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
            members: vec![Member { conn: host.0, name: host_name, present: true, token: String::new(), catching_up: false, team: 0, ping: None, rtt: None }],
            started: false,
            turn: 0,
            scheduled: BTreeMap::new(),
            server_run: false,
            sim_sink: None,
            sim: None,
            turn_ms: vs_net_protocol::TURN_MS,
            delay: vs_net_protocol::DEFAULT_DELAY,
            ping_seq: 0,
            hashes: BTreeMap::new(),
            agreed: 0,
            desyncs: Vec::new(),
            log: Vec::new(),
            snapshot_from: None,
            desync_resyncs: 0,
            // Four hours of turns at 66 ms; a match that runs longer without anyone catching up
            // drops the oldest (and can no longer be caught up from before them).
            log_cap: 4 * 3600 * 1000 / vs_net_protocol::TURN_MS as usize,
            map: None,
            difficulty: None,
            creative: base.creative,
            pick_starts: false,
            custom_map: None,
            start: Default::default(),
            picking: None,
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
        !self.private && !self.started && self.picking.is_none()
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
            teams: self.members.iter().map(|m| m.team).collect(),
            map: self.map,
            difficulty: self.difficulty,
            creative: self.creative,
            pick_starts: self.pick_starts,
            custom_map: self.custom_map.as_ref().map(|(name, _)| name.clone()),
            start: self.start,
            picking: self.picking.as_ref().map(|(config, ticks, picks)| vs_net_protocol::Picking {
                config: config.clone(),
                seconds_left: (*ticks as u64 * vs_net_protocol::TURN_MS).div_ceil(1000) as u32,
                picks: picks.clone(),
            }),
            min_to_start: min_players(self.config.mode),
        }
    }

    /// Everyone in the lobby gets the lobby as they see it.
    pub fn announce(&self) -> Vec<Out> {
        self.members.iter().enumerate().filter(|(_, m)| m.present).map(|(i, m)| Out::one(m.conn, ServerMsg::Lobby(self.view(i)))).collect()
    }

    /// A player joins the lobby. Fails if it's full or the match is already running.
    pub fn join(&mut self, conn: ConnId, name: &str) -> Result<Vec<Out>, String> {
        if self.started || self.picking.is_some() {
            return Err("that game has already started (joining mid-game comes later)".into());
        }
        if self.members.len() >= self.max_players as usize {
            return Err("that lobby is full".into());
        }
        self.members.push(Member { conn, name: clean_name(name, "Player"), present: true, token: String::new(), catching_up: false, team: 0, ping: None, rtt: None });
        Ok(self.announce())
    }

    /// A player leaves (or disconnects). Before the start the lobby closes up around them and
    /// the next player hosts; a running match goes on without them.
    pub fn leave(&mut self, conn: ConnId) -> Vec<Out> {
        if self.started {
            if let Some(m) = self.members.iter_mut().find(|m| m.conn == conn && m.present) {
                m.present = false;
                m.catching_up = false;
            }
            // Their hash no longer holds up the comparison.
            let mut out = self.check_hashes();
            // They were to send a snapshot: ask someone else.
            if self.snapshot_from == Some(conn) {
                self.snapshot_from = None;
                out.extend(self.request_snapshot(None));
            }
            out.extend(self.presence());
            out
        } else {
            if let (Some(i), Some((_, _, picks))) = (self.members.iter().position(|m| m.conn == conn), self.picking.as_mut()) {
                if i < picks.len() {
                    picks.remove(i);
                }
            }
            self.members.retain(|m| m.conn != conn);
            if let Some((config, ..)) = self.picking.as_mut() {
                config.players = self.members.len() as u8;
            }
            if self.members.is_empty() {
                self.picking = None;
                Vec::new()
            } else {
                self.announce()
            }
        }
    }

    /// The host picks the map, difficulty and whether enemies come (before the start).
    pub fn settings(&mut self, conn: ConnId, map: u8, difficulty: u8, creative: bool, pick_starts: bool) -> Result<Vec<Out>, String> {
        if self.started || self.picking.is_some() {
            return Err("the game has already started".into());
        }
        if self.members.first().map(|m| m.conn) != Some(conn) {
            return Err("only the host picks the map".into());
        }
        self.map = Some(map.min(vs_game::maps::presets().len().saturating_sub(1) as u8));
        self.difficulty = Some(difficulty.min(vs_game::maps::EnemySettings::presets().len().saturating_sub(1) as u8));
        self.creative = creative;
        self.pick_starts = pick_starts;
        Ok(self.announce())
    }

    /// The host's own map (or none: the preset) and what everyone starts with. (Announced with
    /// the rest of the settings.)
    pub fn more_settings(&mut self, conn: ConnId, custom_map: Option<(String, String)>, start: vs_game::maps::StartSettings) -> Result<Vec<Out>, String> {
        if self.members.first().map(|m| m.conn) != Some(conn) || self.started {
            return Err("only the host picks the map".into());
        }
        self.custom_map = match custom_map {
            Some((name, digits)) => {
                if digits.len() > 20_000 || vs_game::maps::painted_from_digits(&digits).is_none() {
                    return Err("that map couldn't be read".into());
                }
                Some((clean_name(&name, "Custom map"), digits))
            }
            None => None,
        };
        self.start = start.sanitized();
        Ok(self.announce())
    }

    /// The host ends the match: everyone still here is back in the lobby, ready for another.
    pub fn end_match(&mut self, conn: ConnId) -> Result<Vec<Out>, String> {
        if !self.started {
            return Err("there's no match to end".into());
        }
        // (The host is the first player still here.)
        if self.members.iter().find(|m| m.present).map(|m| m.conn) != Some(conn) {
            return Err("only the host can end the match".into());
        }
        self.members.retain(|m| m.present);
        for m in &mut self.members {
            m.token.clear();
            m.catching_up = false;
        }
        self.started = false;
        self.sim = None;
        self.turn = 0;
        self.scheduled.clear();
        self.hashes.clear();
        self.agreed = 0;
        self.log.clear();
        self.snapshot_from = None;
        self.desync_resyncs = 0;
        log::info!("{}: back to the lobby", self.code);
        let mut out = vec![Out { to: self.conns(), msg: ServerMsg::BackToLobby }];
        out.extend(self.announce());
        Ok(out)
    }

    /// A player picks their team before the start (everyone hears).
    pub fn set_team(&mut self, conn: ConnId, team: u8) -> Result<Vec<Out>, String> {
        if self.started {
            return Err("teams are picked before the start".into());
        }
        let Some(m) = self.members.iter_mut().find(|m| m.conn == conn) else { return Err("you are not in this lobby".into()) };
        m.team = team.min(vs_net_protocol::MAX_TEAMS);
        Ok(self.announce())
    }

    /// Someone said something: everyone here hears it, with their name (and number, in a match).
    pub fn chat(&self, conn: ConnId, text: &str) -> Vec<Out> {
        let Some((i, m)) = self.members.iter().enumerate().find(|(_, m)| m.conn == conn && m.present) else { return Vec::new() };
        let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(vs_net_protocol::MAX_CHAT).collect();
        if text.is_empty() {
            return Vec::new();
        }
        let player = self.started.then_some(i as PlayerId);
        vec![Out { to: self.conns(), msg: ServerMsg::Chat { from: m.name.clone(), player, text } }]
    }

    /// The host starts the match with whoever is in the lobby. `token` makes each player's
    /// rejoin token.
    pub fn start(&mut self, conn: ConnId, token: &mut dyn FnMut() -> String) -> Result<Vec<Out>, String> {
        if self.started || self.picking.is_some() {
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
        // A versus match needs two sides: not everyone on one team.
        if self.config.mode == MatchMode::LastKeepStanding {
            let mut sides: Vec<i32> = self.members.iter().enumerate().map(|(i, m)| if m.team > 0 { 100 + m.team as i32 } else { i as i32 }).collect();
            sides.sort();
            sides.dedup();
            if sides.len() < 2 {
                return Err("everyone is on the same team: someone has to be on another side".into());
            }
        }
        // A keep each: the map (unless the server was given one) grows with the players.
        let mut config = self.config.clone();
        config.players = players;
        // The host's map and difficulty.
        if let Some(p) = self.map.and_then(|m| vs_game::maps::presets().into_iter().nth(m as usize)) {
            config.map = match p.map {
                vs_game::maps::MapChoice::RiverValley => vs_game::maps::MapWire::RiverValley,
                vs_game::maps::MapChoice::Painted(m) => vs_game::maps::MapWire::Painted(m.to_digits()),
            };
        }
        if let Some((_, e)) = self.difficulty.and_then(|d| vs_game::maps::EnemySettings::presets().get(d as usize).copied()) {
            config.enemies = e;
        }
        if let Some((_, digits)) = &self.custom_map {
            config.map = vs_game::maps::MapWire::Painted(digits.clone());
        }
        config.start = self.start;
        config.creative = self.creative;
        if config.world == vs_game::maps::WorldSettings::default() {
            config.world = vs_game::maps::WorldSettings::for_players(players);
        }
        config.teams = if config.mode == MatchMode::LastKeepStanding { self.members.iter().map(|m| m.team).collect() } else { Vec::new() };
        for m in &mut self.members {
            m.token = token();
        }
        if self.pick_starts {
            // Everyone picks a start first (see `clock` and `pick`).
            let ticks = (vs_net_protocol::PICK_SECS as u64 * 1000 / vs_net_protocol::TURN_MS) as u32;
            self.picking = Some((config, ticks, vec![None; players as usize]));
            log::info!("{}: picking starts", self.code);
            return Ok(self.announce());
        }
        // Dealt at random: a seed from the token generator.
        config.start_seed = token().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193)) | 1;
        Ok(self.begin(config))
    }

    /// Picking: the clock ticked. When time is up the match begins with whatever was picked;
    /// once a second everyone hears how long is left.
    pub fn clock(&mut self) -> Vec<Out> {
        let Some((_, ticks, _)) = self.picking.as_mut() else { return Vec::new() };
        *ticks = ticks.saturating_sub(1);
        let left = *ticks;
        if left == 0 {
            return self.end_picking();
        }
        if (left as u64 * vs_net_protocol::TURN_MS) % 1000 < vs_net_protocol::TURN_MS { self.announce() } else { Vec::new() }
    }

    /// A player picks where they start (while picking); the match begins when the time's up.
    pub fn pick(&mut self, conn: ConnId, at: [i32; 2]) -> Result<Vec<Out>, String> {
        let Some(i) = self.members.iter().position(|m| m.conn == conn) else { return Err("you are not in this lobby".into()) };
        let Some((_, _, picks)) = self.picking.as_mut() else { return Err("nobody is picking starts now".into()) };
        if let Some(p) = picks.get_mut(i) {
            *p = Some(at);
        }
        // (Everyone gets the full time: picks can change until it's up.)
        Ok(self.announce())
    }

    fn end_picking(&mut self) -> Vec<Out> {
        let Some((mut config, _, picks)) = self.picking.take() else { return Vec::new() };
        config.starts = picks;
        log::info!("{}: starts picked", self.code);
        self.begin(config)
    }

    /// The match begins with this config: everyone gets their number and token.
    fn begin(&mut self, config: ConfigWire) -> Vec<Out> {
        self.started = true;
        if self.server_run {
            match (config.to_config(), self.sim_sink.clone()) {
                (Ok(c), Some(sink)) => self.sim = Some(crate::sim::SimHandle::spawn(self.code.clone(), c, TURN_TICKS, sink)),
                (Err(e), _) => log::error!("{}: can't build the match: {e}", self.code),
                (_, None) => log::error!("{}: no way to deliver frames (no sim sink)", self.code),
            }
            // (Orders run on the next turn: no delay to schedule them ahead.)
            self.delay = 0;
        }
        let server_run = self.server_run;
        let players = self.members.len() as u8;
        let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
        let mut out: Vec<Out> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| Out::one(m.conn, ServerMsg::Start { config: config.clone(), players, player: i as PlayerId, turn_ticks: TURN_TICKS, names: names.clone(), token: m.token.clone(), server_run }))
            .collect();
        out.extend(self.presence());
        out
    }

    /// Everyone connected hears who is (by player number).
    fn presence(&self) -> Vec<Out> {
        vec![Out { to: self.conns(), msg: ServerMsg::Presence(self.members.iter().map(|m| m.present).collect()) }]
    }

    /// A player who dropped out comes back (on a new connection) with their token. Everyone
    /// then reloads from a snapshot one of the others sends (see [`Room::snapshot`]).
    pub fn rejoin(&mut self, conn: ConnId, token: &str) -> Result<Vec<Out>, String> {
        if !self.started {
            return Err("that game hasn't started".into());
        }
        let Some(i) = self.members.iter().position(|m| !m.token.is_empty() && m.token == token) else {
            return Err("that game doesn't know you (it may be a new one with the same code)".into());
        };
        // (Still marked here on an old connection that hasn't noticed it's dead: this one wins.)
        let m = &mut self.members[i];
        m.conn = conn;
        m.present = true;
        m.catching_up = true;
        log::info!("{} rejoined {} as player {i}", m.name, self.code);
        if let Some(sim) = &self.sim {
            // The server has the game: a save and a full frame from it (see `sim_out`).
            sim.join(conn);
            return Ok(self.presence());
        }
        let mut out = self.request_snapshot(None);
        if out.is_empty() && self.snapshot_from.is_none() {
            // Nobody to catch them up from.
            let m = &mut self.members[i];
            m.present = false;
            m.catching_up = false;
            return Err("nobody else is still in that game to catch you up".into());
        }
        out.extend(self.presence());
        Ok(out)
    }

    /// Ask a player who is up to date for a snapshot (unless one is already coming). `prefer`:
    /// ask this player number if they can.
    fn request_snapshot(&mut self, prefer: Option<PlayerId>) -> Vec<Out> {
        if self.snapshot_from.is_some() {
            return Vec::new();
        }
        let able = |m: &Member| m.present && !m.catching_up;
        let from = prefer.and_then(|p| self.members.get(p as usize).filter(|m| able(m))).or_else(|| self.members.iter().find(|m| able(m)));
        let Some(from) = from.map(|m| m.conn) else { return Vec::new() };
        self.snapshot_from = Some(from);
        vec![Out::one(from, ServerMsg::SnapshotRequest)]
    }

    /// The snapshot arrived: everyone continues from it, with the turns sent since.
    fn snapshot(&mut self, from: ConnId, turn: u32, data: String) -> Vec<Out> {
        if self.snapshot_from != Some(from) {
            return Vec::new();
        }
        self.snapshot_from = None;
        // Turns before the snapshot are in it; keep the ones after for whoever comes back next.
        self.log.retain(|(n, _)| *n >= turn);
        let covered = match self.log.first() {
            Some((n, _)) => *n == turn,
            None => turn == self.turn,
        };
        if !covered {
            // (The log was capped past the snapshot's turn: it can't be caught up from.)
            log::warn!("{}: snapshot at turn {turn} is older than the turns kept", self.code);
            return Vec::new();
        }
        // Old hash reports describe states that are about to be thrown away.
        self.hashes.clear();
        let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
        let mut out = Vec::new();
        for (i, m) in self.members.iter_mut().enumerate().filter(|(_, m)| m.present) {
            m.catching_up = false;
            out.push(Out::one(
                m.conn,
                ServerMsg::Resync { turn, player: i as PlayerId, turn_ticks: TURN_TICKS, names: names.clone(), snapshot: data.clone(), turns: self.log.clone(), server_run: false },
            ));
        }
        log::info!("{}: everyone continues from a snapshot at turn {turn}", self.code);
        out
    }

    fn seat(&self, conn: ConnId) -> Option<PlayerId> {
        self.members.iter().position(|m| m.conn == conn && m.present).map(|i| i as PlayerId)
    }

    /// Commands and hashes from a player in the running match.
    pub fn message(&mut self, from: ConnId, msg: ClientMsg) -> Vec<Out> {
        let Some(from) = self.seat(from).filter(|_| self.started) else { return vec![] };
        match msg {
            ClientMsg::Commands { turn, cmds } => {
                // Too late: the next turn out. (Never further ahead than any delay could ask.)
                let turn = turn.clamp(self.turn, self.turn + MAX_DELAY + 4);
                self.scheduled.entry(turn).or_default().extend(cmds.into_iter().map(|c| (from, c)));
                vec![]
            }
            ClientMsg::Pong(seq) => {
                let m = &mut self.members[from as usize];
                if let Some((s, sent)) = m.ping
                    && s == seq
                {
                    m.ping = None;
                    let ms = sent.elapsed().as_secs_f32() * 1000.0;
                    self.record_rtt(from, ms);
                }
                vec![]
            }
            ClientMsg::Snapshot { turn, data } => {
                let conn = self.members[from as usize].conn;
                self.snapshot(conn, turn, data)
            }
            ClientMsg::Hash { tick, hash } if tick > self.agreed && self.sim.is_none() => {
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
                out.push(Out { to: self.conns(), msg: ServerMsg::Desync { tick, hashes: reports.clone() } });
                // Mend it: everyone reloads from a player who agrees with the most others.
                if self.desync_resyncs < MAX_DESYNC_RESYNCS && self.snapshot_from.is_none() {
                    let votes = |h: u64| reports.iter().filter(|r| r.1 == h).count();
                    if let Some(&(p, _)) = reports.iter().max_by_key(|r| (votes(r.1), std::cmp::Reverse(r.0))) {
                        self.desync_resyncs += 1;
                        out.extend(self.request_snapshot(Some(p)));
                    }
                }
            }
        }
        out
    }

    /// A round trip measured for `player` (ms): smoothed (up fast, down slowly), and the order
    /// delay follows the slowest present player.
    pub fn record_rtt(&mut self, player: PlayerId, ms: f32) {
        let m = &mut self.members[player as usize];
        m.rtt = Some(match m.rtt {
            Some(old) if ms > old => old * 0.5 + ms * 0.5,
            Some(old) => old * 0.9 + ms * 0.1,
            None => ms,
        });
        let slowest = self.members.iter().filter(|m| m.present).filter_map(|m| m.rtt).fold(0.0f32, f32::max);
        self.delay = (((slowest + JITTER_MS) / self.turn_ms.max(1) as f32).ceil() as u32).clamp(1, MAX_DELAY);
    }

    /// About once a second (call every turn): ping everyone connected, telling them the order
    /// delay and their round trip.
    pub fn pings(&mut self) -> Vec<Out> {
        let every = (1000 / self.turn_ms.max(1)).max(1) as u32;
        if !self.started || !self.turn.is_multiple_of(every) {
            return Vec::new();
        }
        let delay = self.delay;
        let mut out = Vec::new();
        for m in self.members.iter_mut().filter(|m| m.present) {
            self.ping_seq += 1;
            m.ping = Some((self.ping_seq, std::time::Instant::now()));
            out.push(Out { to: vec![m.conn], msg: ServerMsg::Ping { seq: self.ping_seq, delay, rtt_ms: m.rtt.unwrap_or(0.0) as u32 } });
        }
        out
    }

    /// Output from the server-run match's thread: a frame for everyone here, or what someone
    /// joining needs.
    pub fn sim_out(&mut self, out: crate::sim::SimOut) -> Vec<Out> {
        match out {
            crate::sim::SimOut::Frame(bytes) => vec![Out { to: self.conns(), msg: ServerMsg::Frame(bytes) }],
            crate::sim::SimOut::Joined { conn, save, full } => {
                let Some(i) = self.members.iter().position(|m| m.conn == conn && m.present) else { return Vec::new() };
                self.members[i].catching_up = false;
                let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
                vec![
                    Out::one(conn, ServerMsg::Resync { turn: self.turn, player: i as PlayerId, turn_ticks: TURN_TICKS, names, snapshot: save, turns: Vec::new(), server_run: true }),
                    Out::one(conn, ServerMsg::Frame(full)),
                ]
            }
        }
    }

    /// The clock ticked: the next turn for everyone (once the match has started).
    pub fn next_turn(&mut self) -> Option<Out> {
        if !self.started {
            return None;
        }
        let later = self.scheduled.split_off(&(self.turn + 1));
        let cmds: Vec<_> = std::mem::replace(&mut self.scheduled, later).into_values().flatten().collect();
        if let Some(sim) = &self.sim {
            // The server runs it: the frame goes out when the match's thread has it.
            sim.turn(cmds);
            self.turn += 1;
            return None;
        }
        self.log.push((self.turn, cmds.clone()));
        if self.log.len() > self.log_cap {
            let extra = self.log.len() - self.log_cap;
            self.log.drain(..extra);
        }
        let msg = ServerMsg::Turn { n: self.turn, cmds };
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

    /// Tokens "t0", "t1", … in order.
    fn tokens() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("t{}", n - 1)
        }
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
        assert!(room.start(2, &mut tokens()).is_err(), "only the host starts");
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(1, 0), (2, 1), (3, 2)]);
        let config = &seats[0].2;
        assert_eq!((config.players, config.mode, config.world), (3, MatchMode::Coop { waves: 10 }, vs_game::maps::WorldSettings::for_players(3)));
        assert!(room.join(4, "Late").is_err(), "no joining mid-game");
        assert!(room.start(1, &mut tokens()).is_err(), "only once");
    }

    #[test]
    fn a_versus_match_needs_two_players_and_a_lobby_fills_up() {
        let mut room = room(2, MatchMode::LastKeepStanding);
        assert!(room.start(1, &mut tokens()).unwrap_err().contains("at least 2"));
        room.join(2, "Bea").unwrap();
        assert!(room.join(3, "Cy").unwrap_err().contains("full"));
        assert!(room.start(1, &mut tokens()).is_ok());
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
        assert!(room.start(1, &mut tokens()).is_err());
        let seats = seats(&room.start(2, &mut tokens()).unwrap());
        assert_eq!(seats.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(2, 0), (3, 1)], "no gap where the old host was");
        room.leave(2);
        assert!(!room.is_empty());
        room.leave(3);
        assert!(room.is_empty());
    }

    #[test]
    fn orders_run_in_the_turn_they_ask_for_and_late_ones_next() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.start(1, &mut tokens()).unwrap();
        // Ann asks for turn 2, Bea for turn 0.
        room.message(1, ClientMsg::Commands { turn: 2, cmds: vec![PlayerCommand::TrainWorker] });
        room.message(2, ClientMsg::Commands { turn: 0, cmds: vec![PlayerCommand::RecruitSoldier] });
        let turns: Vec<_> = (0..3).map(|_| match room.next_turn() {
            Some(Out { msg: ServerMsg::Turn { n, cmds }, .. }) => (n, cmds),
            other => panic!("{other:?}"),
        }).collect();
        assert_eq!(turns, vec![(0, vec![(1, PlayerCommand::RecruitSoldier)]), (1, vec![]), (2, vec![(0, PlayerCommand::TrainWorker)])]);
        // Asking for a turn already gone: the next one out.
        room.message(1, ClientMsg::Commands { turn: 1, cmds: vec![PlayerCommand::TrainWorker] });
        assert!(matches!(room.next_turn(), Some(Out { msg: ServerMsg::Turn { n: 3, cmds }, .. }) if cmds.len() == 1));
    }

    #[test]
    fn the_order_delay_follows_the_slowest_connection() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.start(1, &mut tokens()).unwrap();
        room.turn_ms = 66;
        room.record_rtt(0, 20.0);
        assert_eq!(room.delay, 1, "20 ms + margin fits in a turn");
        room.record_rtt(1, 250.0);
        assert_eq!(room.delay, 5, "(250 + 40) / 66, rounded up");
        // A wildly slow connection doesn't hold everyone hostage.
        for _ in 0..5 {
            room.record_rtt(1, 3000.0);
        }
        assert_eq!(room.delay, MAX_DELAY);
        // Pings go to everyone at the start of each second, with the delay.
        let pings = room.pings();
        assert_eq!(pings.len(), 2);
        assert!(pings.iter().all(|o| matches!(o.msg, ServerMsg::Ping { delay, .. } if delay == MAX_DELAY)));
    }

    #[test]
    fn commands_turns_and_hashes() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.message(1, ClientMsg::Commands { turn: 0, cmds: vec![PlayerCommand::TrainWorker] });
        assert!(room.next_turn().is_none(), "not before the start");
        room.start(1, &mut tokens()).unwrap();
        room.message(2, ClientMsg::Commands { turn: 0, cmds: vec![PlayerCommand::TrainWorker] });
        let Some(Out { to, msg: ServerMsg::Turn { n: 0, cmds } }) = room.next_turn() else { panic!() };
        // Sent as player 1 (their number in the match), not as connection 2.
        assert_eq!((to, cmds), (vec![1, 2], vec![(1, PlayerCommand::TrainWorker)]));

        assert!(room.message(1, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty());
        assert!(room.message(2, ClientMsg::Hash { tick: 30, hash: 7 }).is_empty(), "agree");
        assert_eq!(room.agreed, 30);
        room.message(1, ClientMsg::Hash { tick: 60, hash: 1 });
        let out = room.message(2, ClientMsg::Hash { tick: 60, hash: 2 });
        assert!(matches!(out.first(), Some(Out { msg: ServerMsg::Desync { tick: 60, .. }, .. })), "{out:?}");

        // Someone leaving a running match doesn't hold up the comparison of the rest.
        room.message(1, ClientMsg::Hash { tick: 90, hash: 5 });
        room.leave(2);
        assert_eq!(room.agreed, 90);
        assert_eq!(room.next_turn().unwrap().to, vec![1], "turns only go to who's still here");
    }

    #[test]
    fn a_player_who_drops_out_rejoins_and_everyone_continues_from_a_snapshot() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        room.start(1, &mut tokens()).unwrap();
        for _ in 0..5 {
            room.next_turn();
        }
        // Bea (player 1, token "t1") drops out, then comes back on connection 7.
        room.leave(2);
        assert!(room.rejoin(8, "nope").is_err(), "a wrong token gets nowhere");
        let out = room.rejoin(7, "t1").unwrap();
        // The first player who stayed is asked for a snapshot; everyone hears Bea is back.
        assert!(out.iter().any(|o| o.to == vec![1] && matches!(o.msg, ServerMsg::SnapshotRequest)), "{out:?}");
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Presence(p) if *p == vec![true, true, true])));
        room.next_turn(); // turn 5 goes out while the snapshot is on its way
        // Only the asked player's snapshot counts. It was made before turn 4 ran.
        assert!(room.message(3, ClientMsg::Snapshot { turn: 4, data: "x".into() }).is_empty());
        let out = room.message(1, ClientMsg::Snapshot { turn: 4, data: "save".into() });
        let resyncs: Vec<_> = out.iter().filter_map(|o| if let ServerMsg::Resync { player, turn, turns, snapshot, .. } = &o.msg { Some((o.to[0], *player, *turn, turns.iter().map(|t| t.0).collect::<Vec<_>>(), snapshot.clone())) } else { None }).collect();
        assert_eq!(resyncs.len(), 3, "everyone reloads, not just Bea: {resyncs:?}");
        assert!(resyncs.contains(&(7, 1, 4, vec![4, 5], "save".into())), "Bea keeps her number and gets the turns since: {resyncs:?}");
        // Her commands are hers again.
        room.message(7, ClientMsg::Commands { turn: 0, cmds: vec![PlayerCommand::TrainWorker] });
        let Some(Out { msg: ServerMsg::Turn { cmds, .. }, .. }) = room.next_turn() else { panic!() };
        assert_eq!(cmds, vec![(1, PlayerCommand::TrainWorker)]);
    }

    #[test]
    fn a_snapshot_comes_from_someone_else_if_the_asked_player_leaves_and_nobody_left_means_no_rejoin() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        room.start(1, &mut tokens()).unwrap();
        room.leave(3);
        room.rejoin(9, "t2").unwrap();
        let out = room.leave(1);
        assert!(out.iter().any(|o| o.to == vec![2] && matches!(o.msg, ServerMsg::SnapshotRequest)), "Bea is asked instead: {out:?}");
        // Everyone else gone: nobody can catch a rejoiner up.
        let mut alone = self::room(2, MatchMode::Coop { waves: 5 });
        alone.join(2, "Bea").unwrap();
        alone.start(1, &mut tokens()).unwrap();
        alone.leave(2);
        alone.leave(1);
        assert!(alone.rejoin(5, "t1").is_err());
    }

    #[test]
    fn a_desync_is_mended_from_a_player_who_agrees_with_the_most_others() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        room.start(1, &mut tokens()).unwrap();
        room.message(1, ClientMsg::Hash { tick: 30, hash: 9 });
        room.message(2, ClientMsg::Hash { tick: 30, hash: 4 });
        let out = room.message(3, ClientMsg::Hash { tick: 30, hash: 4 });
        assert!(out.iter().any(|o| matches!(o.msg, ServerMsg::Desync { .. })));
        assert!(out.iter().any(|o| o.to == vec![2] && matches!(o.msg, ServerMsg::SnapshotRequest)), "asked Bea (with the majority): {out:?}");
        let out = room.message(2, ClientMsg::Snapshot { turn: 0, data: "s".into() });
        assert_eq!(out.iter().filter(|o| matches!(o.msg, ServerMsg::Resync { .. })).count(), 3);
    }

    #[test]
    fn chat_reaches_everyone_here_cleaned_and_with_a_number_once_the_match_runs() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        let out = room.chat(2, "  hi\nall  ");
        assert!(matches!(out.as_slice(), [Out { to, msg: ServerMsg::Chat { from, player: None, text } }] if *to == vec![1, 2] && from == "Bea" && text == "hi all"), "{out:?}");
        assert!(room.chat(2, "   ").is_empty(), "nothing to say");
        assert!(room.chat(9, "who?").is_empty(), "not in this lobby");
        room.start(1, &mut tokens()).unwrap();
        let out = room.chat(2, &"x".repeat(1000));
        assert!(matches!(out.as_slice(), [Out { msg: ServerMsg::Chat { player: Some(1), text, .. }, .. }] if text.chars().count() == vs_net_protocol::MAX_CHAT));
    }

    #[test]
    fn teams_are_picked_in_the_lobby_and_a_versus_match_needs_two_sides() {
        let mut room = room(3, MatchMode::LastKeepStanding);
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        for conn in [1, 2, 3] {
            room.set_team(conn, 1).unwrap();
        }
        assert!(room.start(1, &mut tokens()).unwrap_err().contains("same team"));
        let out = room.set_team(3, 9).unwrap();
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.teams == vec![1, 1, vs_net_protocol::MAX_TEAMS])), "everyone sees the teams (capped)");
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats[0].2.teams, vec![1, 1, vs_net_protocol::MAX_TEAMS], "the match gets the teams");
        assert!(room.set_team(1, 2).is_err(), "not after the start");
    }

    #[test]
    fn the_host_picks_the_map_and_difficulty_and_can_bring_everyone_back_for_a_rematch() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        assert!(room.settings(2, 1, 2, true, false).is_err(), "only the host");
        room.settings(1, 1, 2, true, false).unwrap();
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        let config = seats[0].2.to_config().unwrap();
        assert!(matches!(config.map, vs_game::maps::MapChoice::Painted(_)), "the second preset is a painted map");
        assert_eq!((config.enemies, config.creative), (vs_game::maps::EnemySettings::presets()[2].1, true));
        for _ in 0..5 {
            room.next_turn();
        }
        // Cy has gone; the host ends the match and the other two are back in the lobby.
        room.leave(3);
        assert!(room.end_match(2).is_err(), "only the host");
        let out = room.end_match(1).unwrap();
        assert!(out.iter().any(|o| matches!(o.msg, ServerMsg::BackToLobby) && o.to == vec![1, 2]));
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.players.len() == 2)), "{out:?}");
        assert!(room.next_turn().is_none(), "no turns in the lobby");
        // Another match starts from turn 0.
        let again = self::seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(again.len(), 2);
        let Some(Out { msg: ServerMsg::Turn { n, .. }, .. }) = room.next_turn() else { panic!() };
        assert_eq!(n, 0);
    }

    #[test]
    fn players_pick_their_starts_before_the_match_or_get_a_random_deal() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        // Dealt at random: the match starts at once, with a shuffle.
        let seats_now = seats(&room.start(1, &mut tokens()).unwrap());
        assert!(seats_now[0].2.start_seed != 0 && seats_now[0].2.starts.is_empty());
        let mut room = self::room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        room.settings(1, 0, 1, false, true).unwrap();
        let out = room.start(1, &mut tokens()).unwrap();
        assert!(out.iter().all(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.picking.as_ref().is_some_and(|p| p.seconds_left == vs_net_protocol::PICK_SECS))), "picking, not started: {out:?}");
        room.pick(2, [100, -50]).unwrap();
        // Cy leaves; the host picks (and changes their mind): everyone has, but the match only
        // begins when the time is up.
        room.leave(3);
        assert!(seats(&room.pick(1, [-10, 10]).unwrap()).is_empty(), "everyone gets the full time");
        assert!(seats(&room.pick(1, [-200, 30]).unwrap()).is_empty());
        let mut starts = Vec::new();
        for _ in 0..2000 {
            starts = seats(&room.clock());
            if !starts.is_empty() {
                break;
            }
        }
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0].2.starts, vec![Some([-200, 30]), Some([100, -50])]);
        assert_eq!(starts[0].2.players, 2);
        // Time running out starts it with whatever was picked.
        let mut room = self::room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.settings(1, 0, 1, false, true).unwrap();
        room.start(1, &mut tokens()).unwrap();
        room.pick(2, [5, 5]).unwrap();
        let mut begun = Vec::new();
        for _ in 0..2000 {
            begun = seats(&room.clock());
            if !begun.is_empty() {
                break;
            }
        }
        assert_eq!(begun[0].2.starts, vec![None, Some([5, 5])], "time ran out");
    }

    #[test]
    fn the_host_s_own_map_and_starting_units_and_goods_reach_the_match() {
        let mut room = room(2, MatchMode::LastKeepStanding);
        room.join(2, "Bea").unwrap();
        let digits = vs_game::maps::blank_map().to_digits();
        let start = vs_game::maps::StartSettings { workers: 10, soldiers: 4, goods_times: 5 };
        assert!(room.more_settings(2, Some(("Mine".into(), digits.clone())), start).is_err(), "only the host");
        assert!(room.more_settings(1, Some(("Bad".into(), "xyz".into())), start).is_err(), "a map that can't be read");
        let out = room.more_settings(1, Some(("Mine".into(), digits.clone())), start).unwrap();
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.custom_map.as_deref() == Some("Mine") && v.start == start)), "everyone sees it");
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats[0].2.map, vs_game::maps::MapWire::Painted(digits));
        assert_eq!(seats[0].2.start, start);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Eli\n\u{7}  ", "Player"), "Eli");
        assert_eq!(clean_name("   ", "Player"), "Player");
        assert_eq!(clean_name(&"x".repeat(100), "Player").chars().count(), vs_net_protocol::MAX_NAME);
    }
}
