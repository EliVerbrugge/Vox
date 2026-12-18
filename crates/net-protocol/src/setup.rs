//! How a match is set up: what a lobby's host chose, made into the match's config. The server's
//! lobbies and the headless client's local runner (`crates/bot`) both build matches this way,
//! so a match set up either way is the same game.

use vs_sim::maps::{ConfigWire, EnemySettings, MapChoice, MapWire, MatchMode, StartSettings, WorldSettings};

/// A lobby's choices.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchSetup {
    pub mode: MatchMode,
    /// A preset of `vs_sim::maps::presets` (`None`: the server's own map).
    pub map: Option<u8>,
    /// A preset of `EnemySettings::presets` (`None`: the server's own).
    pub difficulty: Option<u8>,
    /// A painted map: its name and its digits (instead of `map`).
    pub custom_map: Option<(String, String)>,
    pub start: StartSettings,
    pub rules: vs_sim::rules::Rules,
    /// No enemy waves.
    pub creative: bool,
    /// Fog of war (off: everyone sees the whole map).
    pub fog: bool,
    /// Each player's team (0: on their own), for last keep standing.
    pub teams: Vec<u8>,
}

impl Default for MatchSetup {
    fn default() -> Self {
        Self { mode: MatchMode::default(), map: None, difficulty: None, custom_map: None, start: StartSettings::default(), rules: vs_sim::rules::Rules::standard(), creative: false, fog: false, teams: Vec::new() }
    }
}

impl MatchSetup {
    /// The match for `players` players on top of `base` (the server's config), without its
    /// start seed (the caller deals that) or picked starts.
    pub fn config(&self, base: &ConfigWire, players: u8) -> ConfigWire {
        let mut config = base.clone();
        config.mode = self.mode;
        config.players = players;
        if let Some(p) = self.map.and_then(|m| vs_sim::maps::presets().into_iter().nth(m as usize)) {
            config.map = match p.map {
                MapChoice::RiverValley => MapWire::RiverValley,
                MapChoice::Painted(m) => MapWire::Painted(m.to_digits()),
            };
        }
        if let Some((_, e)) = self.difficulty.and_then(|d| EnemySettings::presets().get(d as usize).copied()) {
            config.enemies = e;
        }
        if let Some((_, digits)) = &self.custom_map {
            config.map = MapWire::Painted(digits.clone());
        }
        config.start = self.start.sanitized();
        config.rules = self.rules.clone();
        config.creative = self.creative;
        config.fog = self.fog;
        // A keep each: the map (unless the server was given one) grows with the players.
        if config.world == WorldSettings::default() {
            config.world = WorldSettings::for_players(players);
        }
        config.teams = if config.mode == MatchMode::LastKeepStanding { self.teams.clone() } else { Vec::new() };
        config
    }
}
