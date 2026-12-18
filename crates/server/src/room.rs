//! One lobby, which becomes one match when its host starts it: the server runs the match on
//! its own thread ([`crate::sim`]) and sends everyone its frames. No networking: the socket layer
//! feeds the room messages and sends what it returns. Kept pure so it's easy to test.

use vs_sim::maps::{ConfigWire, MatchMode};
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
    /// Their team in a last-keep-standing match (0: alone).
    team: u8,
    /// The ping awaiting their answer: its number and when it went.
    ping: Option<(u32, std::time::Instant)>,
    /// Their last few round trips (ms), oldest first: see [`Room::rtt`].
    rtts: Vec<f32>,
    /// They get the tiles as they change (they've had the map).
    tiles: bool,
    /// They get the records as they change (they've had them all).
    state: bool,
    /// They get the blocks as they change (they've had every change).
    blocks: bool,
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
    pending: Vec<crate::sim::Order>,
    /// Milliseconds a turn takes (the server's clock).
    pub turn_ms: u64,
    ping_seq: u32,
    /// The host's choices: map preset, difficulty preset (`None`: the server's), no enemies.
    map: Option<u8>,
    difficulty: Option<u8>,
    creative: bool,
    /// Fog of war.
    fog: bool,
    /// Players pick their starts before the match (else the sites are dealt at random).
    pick_starts: bool,
    /// The host's own map (name, digits) instead of a preset.
    custom_map: Option<(String, String)>,
    /// What everyone starts with.
    start: vs_sim::maps::StartSettings,
    /// The rules the match will be played by (checked).
    rules: vs_sim::rules::Rules,
    /// Picking now: the match's config, turns of the clock left, each player's pick.
    picking: Option<(ConfigWire, u32, Vec<Option<[i32; 2]>>)>,
    /// Where a server-run match's thread sends its output.
    pub sim_sink: Option<crate::sim::SimSink>,
    /// The running server-run match.
    sim: Option<crate::sim::SimHandle>,
    /// The running match's config (told again to whoever comes back).
    begun: Option<ConfigWire>,
}


/// Round trips a player's shown one is the median of (one a second).
const RTT_SAMPLES: usize = 5;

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
            members: vec![Member { conn: host.0, name: host_name, present: true, token: String::new(), team: 0, ping: None, rtts: Vec::new(), tiles: false, state: false, blocks: false }],
            started: false,
            turn: 0,
            pending: Vec::new(),
            sim_sink: None,
            sim: None,
            begun: None,
            turn_ms: vs_net_protocol::TURN_MS,
            ping_seq: 0,
            map: None,
            difficulty: None,
            creative: base.creative,
            fog: base.fog,
            pick_starts: false,
            custom_map: None,
            start: Default::default(),
            rules: vs_sim::rules::Rules::standard(),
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
            fog: self.fog,
            pick_starts: self.pick_starts,
            custom_map: self.custom_map.as_ref().map(|(name, _)| name.clone()),
            start: self.start,
            picking: self.picking.as_ref().map(|(config, ticks, picks)| vs_net_protocol::Picking {
                config: config.clone(),
                seconds_left: (*ticks as u64 * vs_net_protocol::TURN_MS).div_ceil(1000) as u32,
                picks: picks.clone(),
            }),
            min_to_start: min_players(self.config.mode),
            rules: self.rules.name.clone(),
            rule_changes: self.rules.differences(),
            rule_presets: vs_sim::rules::Rules::presets().into_iter().map(|r| r.name).collect(),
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
        self.members.push(Member { conn, name: clean_name(name, "Player"), present: true, token: String::new(), team: 0, ping: None, rtts: Vec::new(), tiles: false, state: false, blocks: false });
        Ok(self.announce())
    }

    /// A player leaves (or disconnects). Before the start the lobby closes up around them and
    /// the next player hosts; a running match goes on without them.
    pub fn leave(&mut self, conn: ConnId) -> Vec<Out> {
        if self.started {
            if let Some(m) = self.members.iter_mut().find(|m| m.conn == conn && m.present) {
                m.present = false;
            }
            self.presence()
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

    /// The host picks the map, difficulty, whether enemies come and fog of war (before the start).
    pub fn settings(&mut self, conn: ConnId, map: u8, difficulty: u8, creative: bool, pick_starts: bool, fog: bool) -> Result<Vec<Out>, String> {
        if self.started || self.picking.is_some() {
            return Err("the game has already started".into());
        }
        if self.members.first().map(|m| m.conn) != Some(conn) {
            return Err("only the host picks the map".into());
        }
        self.map = Some(map.min(vs_sim::maps::presets().len().saturating_sub(1) as u8));
        // (Past the presets: the server's own enemies, as before any choice.)
        self.difficulty = ((difficulty as usize) < vs_sim::maps::EnemySettings::presets().len()).then_some(difficulty);
        self.creative = creative;
        self.fog = fog;
        self.pick_starts = pick_starts;
        Ok(self.announce())
    }

    /// The host's own map (or none: the preset) and what everyone starts with. (Announced with
    /// the rest of the settings.)
    pub fn more_settings(&mut self, conn: ConnId, custom_map: Option<(String, String)>, start: vs_sim::maps::StartSettings) -> Result<Vec<Out>, String> {
        if self.members.first().map(|m| m.conn) != Some(conn) || self.started {
            return Err("only the host picks the map".into());
        }
        self.custom_map = match custom_map {
            Some((name, digits)) => {
                if digits.len() > 20_000 || vs_sim::maps::painted_from_digits(&digits).is_none() {
                    return Err("that map couldn't be read".into());
                }
                Some((clean_name(&name, "Custom map"), digits))
            }
            None => None,
        };
        self.start = start.sanitized();
        Ok(self.announce())
    }

    /// The host picks the rules (before the start): a preset or a rule set of their own, which
    /// has to pass the game's checks.
    pub fn set_rules(&mut self, conn: ConnId, choice: vs_net_protocol::RulesChoice) -> Result<Vec<Out>, String> {
        if self.members.first().map(|m| m.conn) != Some(conn) || self.started || self.picking.is_some() {
            return Err("only the host picks the rules, before the start".into());
        }
        let rules = match choice {
            vs_net_protocol::RulesChoice::Preset(name) => vs_sim::rules::Rules::preset(&name).ok_or_else(|| format!("no rules called \"{name}\""))?,
            vs_net_protocol::RulesChoice::Custom(rules) => rules,
        };
        rules.check().map_err(|why| format!("those rules can't be played: {why}"))?;
        self.rules = rules;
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
        }
        self.started = false;
        self.sim = None;
        self.begun = None;
        self.turn = 0;
        self.pending.clear();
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
        // (The lobby's choices on top of the server's config: see `MatchSetup`.)
        let setup = vs_net_protocol::MatchSetup {
            mode: self.config.mode,
            map: self.map,
            difficulty: self.difficulty,
            custom_map: self.custom_map.clone(),
            start: self.start,
            rules: self.rules.clone(),
            creative: self.creative,
            fog: self.fog,
            teams: self.members.iter().map(|m| m.team).collect(),
        };
        let mut config = setup.config(&self.config, players);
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
        self.begun = Some(config.clone());
        // (No sink: a room under test, which only hands out commands; see `next_turn`.)
        match (config.to_config(), self.sim_sink.clone()) {
            (Ok(c), Some(sink)) => self.sim = Some(crate::sim::SimHandle::spawn(self.code.clone(), c, TURN_TICKS, sink)),
            (Err(e), _) => log::error!("{}: can't build the match: {e}", self.code),
            (_, None) => {}
        }
        let players = self.members.len() as u8;
        let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
        let mut out: Vec<Out> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| Out::one(m.conn, ServerMsg::Start { config: config.clone(), players, player: i as PlayerId, names: names.clone(), token: m.token.clone() }))
            .collect();
        out.extend(self.presence());
        out
    }

    /// Everyone connected hears who is (by player number).
    fn presence(&self) -> Vec<Out> {
        vec![Out { to: self.conns(), msg: ServerMsg::Presence(self.members.iter().map(|m| m.present).collect()) }]
    }

    /// A player who dropped out comes back (on a new connection) with their token: they are
    /// told the match's start again, and ask for their feeds again.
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
        // (Feeds belong to the connection: a new one asks again.)
        m.tiles = false;
        m.state = false;
        m.blocks = false;
        log::info!("{} rejoined {} as player {i}", m.name, self.code);
        let mut out = Vec::new();
        if let Some(config) = &self.begun {
            let names: Vec<String> = self.members.iter().map(|m| m.name.clone()).collect();
            let start = ServerMsg::Start { config: config.clone(), players: self.members.len() as u8, player: i as PlayerId, names, token: self.members[i].token.clone() };
            out.push(Out::one(conn, start));
        }
        out.extend(self.presence());
        Ok(out)
    }

    fn seat(&self, conn: ConnId) -> Option<PlayerId> {
        self.members.iter().position(|m| m.conn == conn && m.present).map(|i| i as PlayerId)
    }

    /// Commands and pongs from a player in the running match.
    pub fn message(&mut self, from: ConnId, msg: ClientMsg) -> Vec<Out> {
        let Some(from) = self.seat(from).filter(|_| self.started) else { return vec![] };
        match msg {
            ClientMsg::Actions(actions) => {
                self.pending.extend(actions.into_iter().map(|(seq, a)| (from, seq, a.command())));
                vec![]
            }
            ClientMsg::Plan { seq, action } => {
                if let Some(sim) = &self.sim {
                    sim.plan(from, seq, action);
                }
                vec![]
            }
            ClientMsg::Watch(vs_net_protocol::Feed::Tiles) => {
                // (They get the tiles' changes once the map has gone to them, see `sim_out`.)
                if let Some(sim) = &self.sim {
                    sim.map(self.members[from as usize].conn, from);
                }
                vec![]
            }
            ClientMsg::Unwatch(vs_net_protocol::Feed::Tiles) => {
                self.members[from as usize].tiles = false;
                vec![]
            }
            ClientMsg::Watch(vs_net_protocol::Feed::State) => {
                if let Some(sim) = &self.sim {
                    sim.state(self.members[from as usize].conn, from);
                }
                vec![]
            }
            ClientMsg::Unwatch(vs_net_protocol::Feed::State) => {
                self.members[from as usize].state = false;
                vec![]
            }
            ClientMsg::Watch(vs_net_protocol::Feed::Blocks) => {
                if let Some(sim) = &self.sim {
                    sim.blocks(self.members[from as usize].conn, from);
                }
                vec![]
            }
            ClientMsg::Unwatch(vs_net_protocol::Feed::Blocks) => {
                self.members[from as usize].blocks = false;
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
            _ => vec![],
        }
    }

    /// A round trip measured for `player` (ms): smoothed (up fast, down slowly).
    pub fn record_rtt(&mut self, player: PlayerId, ms: f32) {
        let m = &mut self.members[player as usize];
        if m.rtts.len() >= RTT_SAMPLES {
            m.rtts.remove(0);
        }
        m.rtts.push(ms);
    }

    /// A player's round trip (ms; 0 before the first): the median of their last few. One slow
    /// answer doesn't count (the client was busy, e.g. building the world as the match began:
    /// smoothing used to carry that for 20 s), a lasting change shows within a few seconds.
    fn rtt(m: &Member) -> u32 {
        let mut v = m.rtts.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        // (The lower middle of an even count: the first slow answer of two doesn't count either.)
        v.get(v.len().saturating_sub(1) / 2).map_or(0, |ms| *ms as u32)
    }

    /// About once a second (call every turn): ping everyone connected, telling them their round
    /// trip.
    pub fn pings(&mut self) -> Vec<Out> {
        let every = (1000 / self.turn_ms.max(1)).max(1) as u32;
        if !self.started || !self.turn.is_multiple_of(every) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for m in self.members.iter_mut().filter(|m| m.present) {
            self.ping_seq += 1;
            m.ping = Some((self.ping_seq, std::time::Instant::now()));
            out.push(Out { to: vec![m.conn], msg: ServerMsg::Ping { seq: self.ping_seq, rtt_ms: Self::rtt(m) } });
        }
        out
    }

    /// Output from the match's thread: each player's feeds, answers and plans.
    pub fn sim_out(&mut self, out: crate::sim::SimOut) -> Vec<Out> {
        match out {
            // Each player gets theirs (as they see the game).
            // Each player hears about their own commands.
            crate::sim::SimOut::Answers(answers) => {
                let mut by_player: std::collections::BTreeMap<PlayerId, Vec<vs_sim::commands::Answer>> = std::collections::BTreeMap::new();
                for (p, a) in answers {
                    by_player.entry(p).or_default().push(a);
                }
                by_player
                    .into_iter()
                    .filter_map(|(p, list)| self.members.get(p as usize).filter(|m| m.present).map(|m| Out::one(m.conn, ServerMsg::Answers(list))))
                    .collect()
            }
            crate::sim::SimOut::Planned(player, seq, plan) => {
                self.members.get(player as usize).filter(|m| m.present).map(|m| Out::one(m.conn, ServerMsg::Planned { seq, plan })).into_iter().collect()
            }
            crate::sim::SimOut::FullBlocks { conn, blocks } => {
                let Some(m) = self.members.iter_mut().find(|m| m.conn == conn && m.present) else { return Vec::new() };
                m.blocks = true;
                vec![Out::one(conn, ServerMsg::Blocks(blocks))]
            }
            // Each watching player gets the blocks as they see them.
            crate::sim::SimOut::Blocks(per) => per
                .into_iter()
                .zip(&self.members)
                .filter(|(b, m)| m.present && m.blocks && !b.is_empty())
                .map(|(b, m)| Out::one(m.conn, ServerMsg::Blocks(Box::new(b))))
                .collect(),
            crate::sim::SimOut::Map { conn, map } => {
                let Some(m) = self.members.iter_mut().find(|m| m.conn == conn && m.present) else { return Vec::new() };
                m.tiles = true;
                vec![Out::one(conn, ServerMsg::Map(map))]
            }
            crate::sim::SimOut::FullState { conn, state } => {
                let Some(m) = self.members.iter_mut().find(|m| m.conn == conn && m.present) else { return Vec::new() };
                m.state = true;
                vec![Out::one(conn, ServerMsg::State(state))]
            }
            // Each watching player gets their own.
            crate::sim::SimOut::State(states) => states
                .into_iter()
                .zip(&self.members)
                .filter(|(s, m)| m.present && m.state && !s.is_empty())
                .map(|(s, m)| Out::one(m.conn, ServerMsg::State(Box::new(s))))
                .collect(),
            // Each watching player gets the tiles as they see them.
            crate::sim::SimOut::Tiles(per) => per
                .into_iter()
                .zip(&self.members)
                .filter(|(t, m)| m.present && m.tiles && !t.is_empty())
                .map(|(t, m)| Out::one(m.conn, t.into()))
                .collect(),
        }
    }

    /// The clock ticked: the match runs its next turn with the commands that came in since the
    /// last (once it has started). Those commands, as handed to the match.
    pub fn next_turn(&mut self) -> Vec<crate::sim::Order> {
        if !self.started {
            return Vec::new();
        }
        let cmds = std::mem::take(&mut self.pending);
        if let Some(sim) = &self.sim {
            // The frame goes out when the match's thread has it.
            sim.turn(cmds.clone());
        }
        self.turn += 1;
        cmds
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vs_sim::actions::Action;
    use vs_sim::commands::PlayerCommand;

    fn base() -> ConfigWire {
        (&vs_sim::maps::GameConfig::default()).into()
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
        assert!(room.next_turn().is_empty(), "waits in the lobby");
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        assert!(room.start(2, &mut tokens()).is_err(), "only the host starts");
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(1, 0), (2, 1), (3, 2)]);
        let config = &seats[0].2;
        assert_eq!((config.players, config.mode, config.world), (3, MatchMode::Coop { waves: 10 }, vs_sim::maps::WorldSettings::for_players(3)));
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
    fn commands_run_on_the_next_turn_as_the_player_who_sent_them() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.message(1, ClientMsg::Actions(vec![(1, Action::Train { unit: "worker".into(), at: None })]));
        assert!(room.next_turn().is_empty(), "not before the start");
        room.start(1, &mut tokens()).unwrap();
        room.message(2, ClientMsg::Actions(vec![(7, Action::Train { unit: "worker".into(), at: None })]));
        room.message(1, ClientMsg::Actions(vec![(2, Action::Train { unit: "soldier".into(), at: None }), (3, Action::CallWave)]));
        // Bea is player 1 in the match (not connection 2), and orders keep their arrival order
        // and their sequence numbers.
        assert_eq!(room.next_turn(), vec![(1, 7, PlayerCommand::TrainWorker), (0, 2, PlayerCommand::RecruitSoldier), (0, 3, PlayerCommand::CallWave)]);
        assert!(room.next_turn().is_empty(), "each order runs once");
        // Someone who left gives no more orders.
        room.leave(2);
        room.message(2, ClientMsg::Actions(vec![(8, Action::Train { unit: "worker".into(), at: None })]));
        assert!(room.next_turn().is_empty());
    }

    #[test]
    fn round_trips_are_measured_and_everyone_is_pinged_once_a_second() {
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.start(1, &mut tokens()).unwrap();
        room.turn_ms = 66;
        room.record_rtt(1, 250.0);
        let pings = room.pings();
        assert_eq!(pings.len(), 2);
        assert!(pings.iter().any(|o| o.to == vec![2] && matches!(o.msg, ServerMsg::Ping { rtt_ms: 250, .. })), "{pings:?}");
        room.next_turn();
        assert!(room.pings().is_empty(), "not again until the next second");
        // One slow answer (the client was busy) among quick ones doesn't count; a lasting change
        // does, within a few.
        let shown = |room: &mut Room| Room::rtt(&room.members[1]);
        for ms in [20.0, 900.0, 22.0, 21.0, 23.0] {
            room.record_rtt(1, ms);
        }
        assert_eq!(shown(&mut room), 22);
        for _ in 0..3 {
            room.record_rtt(1, 300.0);
        }
        assert_eq!(shown(&mut room), 300);
    }

    #[test]
    fn a_player_who_drops_out_rejoins_with_their_token() {
        let mut room = room(3, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.join(3, "Cy").unwrap();
        room.start(1, &mut tokens()).unwrap();
        for _ in 0..5 {
            room.next_turn();
        }
        // Bea (player 1, token "t1") drops out, then comes back on connection 7.
        let out = room.leave(2);
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Presence(p) if *p == vec![true, false, true])));
        assert!(room.rejoin(8, "nope").is_err(), "a wrong token gets nowhere");
        let out = room.rejoin(7, "t1").unwrap();
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Presence(p) if *p == vec![true, true, true])));
        // Her commands are hers again.
        room.message(7, ClientMsg::Actions(vec![(1, Action::Train { unit: "worker".into(), at: None })]));
        assert_eq!(room.next_turn(), vec![(1, 1, PlayerCommand::TrainWorker)]);
        // A match that hasn't started can't be rejoined.
        let mut lobby = self::room(2, MatchMode::Coop { waves: 5 });
        assert!(lobby.rejoin(5, "t0").is_err());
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
        assert!(room.settings(2, 1, 2, true, false, false).is_err(), "only the host");
        room.settings(1, 1, 2, true, false, true).unwrap();
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        let config = seats[0].2.to_config().unwrap();
        assert!(matches!(config.map, vs_sim::maps::MapChoice::Painted(_)), "the second preset is a painted map");
        assert_eq!((config.enemies, config.creative, config.fog), (vs_sim::maps::EnemySettings::presets()[2].1, true, true));
        for _ in 0..5 {
            room.next_turn();
        }
        // Cy has gone; the host ends the match and the other two are back in the lobby.
        room.leave(3);
        assert!(room.end_match(2).is_err(), "only the host");
        let out = room.end_match(1).unwrap();
        assert!(out.iter().any(|o| matches!(o.msg, ServerMsg::BackToLobby) && o.to == vec![1, 2]));
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.players.len() == 2)), "{out:?}");
        room.message(1, ClientMsg::Actions(vec![(1, Action::Train { unit: "worker".into(), at: None })]));
        assert!(room.next_turn().is_empty(), "no turns in the lobby");
        // Another match starts from turn 0.
        let again = self::seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(again.len(), 2);
        assert_eq!(room.turn, 0);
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
        room.settings(1, 0, 1, false, true, false).unwrap();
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
        room.settings(1, 0, 1, false, true, false).unwrap();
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
        let digits = vs_sim::maps::blank_map().to_digits();
        let start = vs_sim::maps::StartSettings { workers: 10, soldiers: 4, goods_times: 5 };
        assert!(room.more_settings(2, Some(("Mine".into(), digits.clone())), start).is_err(), "only the host");
        assert!(room.more_settings(1, Some(("Bad".into(), "xyz".into())), start).is_err(), "a map that can't be read");
        let out = room.more_settings(1, Some(("Mine".into(), digits.clone())), start).unwrap();
        assert!(out.iter().any(|o| matches!(&o.msg, ServerMsg::Lobby(v) if v.custom_map.as_deref() == Some("Mine") && v.start == start)), "everyone sees it");
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats[0].2.map, vs_sim::maps::MapWire::Painted(digits));
        assert_eq!(seats[0].2.start, start);
    }

    #[test]
    fn only_those_who_have_had_the_map_get_the_tiles_as_they_change() {
        use vs_net_protocol::Feed;
        use vs_sim::tiles::{TileChange, TileChanges, TileUpdate};
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.start(1, &mut tokens()).unwrap();
        let one = TileChange { at: [1, 2], tile: vs_sim::tiles::Tile { height: 3, ground: vs_sim::tiles::Ground::Grass, water: 0, tree: false, feature: vs_sim::tiles::Feature::None, under: None } };
        let changes = || crate::sim::SimOut::Tiles(vec![TileUpdate::Changes(TileChanges { tick: 4, tiles: vec![one] }), TileUpdate::Changes(TileChanges { tick: 4, tiles: vec![one] })]);
        let to = |out: Vec<Out>| out.into_iter().flat_map(|o| o.to).collect::<Vec<_>>();
        assert!(room.sim_out(changes()).is_empty(), "nobody is watching");
        room.message(2, ClientMsg::Watch(Feed::Tiles));
        let map = vs_sim::tiles::Map { tick: 3, lattice: vs_sim::tiles::LatticeInfo::of(&vs_core::lattice::Lattice::SQUARE8), origin: [0, 0], width: 0, depth: 0, region: 32, regions: Vec::new() };
        let out = room.sim_out(crate::sim::SimOut::Map { conn: 2, map });
        assert!(matches!(out.as_slice(), [Out { to, msg: ServerMsg::Map(_) }] if to == &[2]), "{out:?}");
        assert_eq!(to(room.sim_out(changes())), vec![2], "Bea has the map: she gets the changes");
        room.message(2, ClientMsg::Unwatch(Feed::Tiles));
        assert!(room.sim_out(changes()).is_empty(), "and stops when she asks");
    }

    #[test]
    fn each_watching_player_gets_their_own_records() {
        use vs_net_protocol::Feed;
        use vs_sim::view::State;
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        room.start(1, &mut tokens()).unwrap();
        let state = |tick: u64| State { tick, full: false, spawned: Vec::new(), changed: Vec::new(), moved: Default::default(), gone: vec![tick as u32], hidden: Vec::new(), sight: None, sight_changes: Default::default(), player: None, orders: None, events: Vec::new(), players: None, jobs: Vec::new(), jobs_done: Vec::new(), shots: None };
        assert!(room.sim_out(crate::sim::SimOut::State(vec![state(1), state(2)])).is_empty(), "nobody is watching");
        room.message(1, ClientMsg::Watch(Feed::State));
        room.message(2, ClientMsg::Watch(Feed::State));
        for conn in [1, 2] {
            let out = room.sim_out(crate::sim::SimOut::FullState { conn, state: Box::new(State { full: true, ..state(0) }) });
            assert!(matches!(out.as_slice(), [Out { to, msg: ServerMsg::State(s) }] if to == &[conn] && s.full), "{out:?}");
        }
        let out = room.sim_out(crate::sim::SimOut::State(vec![state(1), state(2)]));
        let got: Vec<(ConnId, u64)> = out.iter().map(|o| match &o.msg { ServerMsg::State(s) => (o.to[0], s.tick), m => panic!("{m:?}") }).collect();
        assert_eq!(got, vec![(1, 1), (2, 2)], "player 0's to Ann, player 1's to Bea");
        room.message(1, ClientMsg::Unwatch(Feed::State));
        let out = room.sim_out(crate::sim::SimOut::State(vec![state(1), state(2)]));
        assert!(matches!(out.as_slice(), [Out { to, .. }] if to == &[2]), "{out:?}");
    }

    #[test]
    fn the_host_picks_rules_that_pass_the_checks_and_the_match_gets_them() {
        use vs_net_protocol::RulesChoice;
        let mut room = room(2, MatchMode::Coop { waves: 5 });
        room.join(2, "Bea").unwrap();
        assert!(room.set_rules(2, RulesChoice::Preset("glass cannons".into())).is_err(), "only the host");
        assert!(room.set_rules(1, RulesChoice::Preset("no such rules".into())).unwrap_err().contains("no rules called"));
        let mut broken = vs_sim::rules::Rules::standard();
        broken.units.retain(|u| u.id != "soldier");
        assert!(room.set_rules(1, RulesChoice::Custom(broken)).unwrap_err().contains("soldier"), "refused, saying why");
        let out = room.set_rules(1, RulesChoice::Preset("glass cannons".into())).unwrap();
        let view = out.iter().find_map(|o| if let ServerMsg::Lobby(v) = &o.msg { Some(v.clone()) } else { None }).expect("everyone sees it");
        assert_eq!(view.rules, "glass cannons");
        assert!(view.rule_changes.iter().any(|c| c.starts_with("soldier: health")), "{:?}", view.rule_changes);
        assert!(view.rule_presets.contains(&"standard".to_string()));
        let seats = seats(&room.start(1, &mut tokens()).unwrap());
        assert_eq!(seats[0].2.rules.name, "glass cannons", "the match is played by them");
        assert!(room.set_rules(1, RulesChoice::Preset("standard".into())).is_err(), "not once it's started");
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Eli\n\u{7}  ", "Player"), "Eli");
        assert_eq!(clean_name("   ", "Player"), "Player");
        assert_eq!(clean_name(&"x".repeat(100), "Player").chars().count(), vs_net_protocol::MAX_NAME);
    }
}
