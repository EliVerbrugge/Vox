//! Map choices: the procedural default plus painted presets, and player-drawn maps.

use vs_voxel::biomes::{Biome, BiomeMap};

/// Painted maps are this many cells across.
pub const MAP_CELLS: u32 = 64;
/// World area a map covers (matches the generated world: chunks -4..4 × 32 blocks).
pub const MAP_ORIGIN: (f32, f32) = (-128.0, -128.0);
pub const MAP_EXTENT: f32 = 256.0;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub enum MapChoice {
    /// Rolling hills, a mountain range and a winding river, from noise.
    #[default]
    RiverValley,
    Painted(BiomeMap),
}

/// Everything that varies between games. Kept as a resource so save games can record it.
#[derive(Debug, Clone, Default, bevy_ecs::prelude::Resource, serde::Serialize, serde::Deserialize)]
pub struct GameConfig {
    pub map: MapChoice,
    pub enemies: EnemySettings,
    pub world: WorldSettings,
    /// Players in the match (0 or 1: single player). See `players::count`.
    #[serde(default)]
    pub players: u8,
    /// Creative: no enemies at all (building, gathering and costs as usual).
    #[serde(default)]
    pub creative: bool,
    /// Fog of war: players are only told what they can see (see `vision`). Off: everyone sees
    /// the whole map.
    #[serde(default)]
    pub fog: bool,
    /// How a match with several players is won.
    #[serde(default)]
    pub mode: MatchMode,
    /// Alliances in a last-keep-standing match: each player's team (1 and up), by player number;
    /// 0 (or missing) plays alone. Allies don't fight each other and win together.
    #[serde(default)]
    pub teams: Vec<u8>,
    /// Where players chose to start (x, z), by player number; `None` (or missing): wherever
    /// the world puts them. Generation 5 worlds only.
    #[serde(default)]
    pub starts: Vec<Option<[i32; 2]>>,
    /// Deals the start sites out to players in a shuffled order (0: in player order).
    #[serde(default)]
    pub start_seed: u32,
    /// What each player starts with (a multiplayer lobby's choice; single player: the usual).
    #[serde(default)]
    pub start: StartSettings,
    /// The game's rules: its kinds of units and structures and their numbers (standard unless
    /// the host chose others; see `rules`).
    #[serde(default)]
    pub rules: crate::rules::Rules,
}

/// What each player starts the game with: workers, soldiers, and the starting goods so many
/// times over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StartSettings {
    pub workers: u16,
    pub soldiers: u8,
    pub goods_times: u8,
}

impl Default for StartSettings {
    fn default() -> Self {
        Self { workers: 6, soldiers: 0, goods_times: 1 }
    }
}

impl StartSettings {
    /// The lobby's choices.
    pub const WORKERS: [u16; 6] = [3, 6, 10, 15, 20, 30];
    pub const SOLDIERS: [u8; 5] = [0, 2, 4, 8, 12];
    pub const GOODS: [(u8, &'static str); 4] = [(1, "Normal goods"), (2, "Double goods"), (5, "Five times the goods"), (20, "Plenty of goods")];

    /// (Workers up to 500 and soldiers up to 40: more than the lobby offers, for the stress test,
    /// `vs_sim::bench::STRESS_WORKERS`.)
    pub fn sanitized(self) -> Self {
        Self { workers: self.workers.clamp(1, 500), soldiers: self.soldiers.min(40), goods_times: self.goods_times.clamp(1, 20) }
    }
}

/// How a match is won.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum MatchMode {
    /// Each player plays until their keep falls (a game alone).
    #[default]
    Survival,
    /// The last keep standing wins.
    LastKeepStanding,
    /// Everyone still standing wins together once each of them has beaten this many waves.
    Coop { waves: u32 },
}

impl MatchMode {
    /// From `last-keep`, `coop:N` or `survival` (command lines, links).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "last-keep" => Some(Self::LastKeepStanding),
            "survival" => Some(Self::Survival),
            _ => s.strip_prefix("coop:").and_then(|n| n.parse().ok()).filter(|n| *n > 0).map(|waves| Self::Coop { waves }),
        }
    }

    /// For players, e.g. "co-op: survive 10 waves".
    pub fn label(self) -> String {
        match self {
            Self::Survival => "survival".into(),
            Self::LastKeepStanding => "last keep standing".into(),
            Self::Coop { waves } => format!("co-op: survive {waves} waves"),
        }
    }
}

/// Biggest world: 64 chunks (2048 blocks) across (a match of 7 or 8 players). Measured
/// natively: about 4x a default world's generation time and chunks, with ticks costing about
/// the same.
pub const MAX_HALF_CHUNKS: i32 = 32;

/// The shape of the generated world. Part of the config (and of save games) so a saved game
/// regenerates exactly the world it was played on, even after the defaults change.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WorldSettings {
    /// The world spans `2 * half_chunks` chunks (of 32 blocks) on each side.
    pub half_chunks: i32,
    /// River centre line at z = 0, meander amplitude and wavelength, and half its width.
    pub river_x: f32,
    pub river_amplitude: f32,
    pub river_wavelength: f32,
    pub river_half_width: f32,
    /// Little sand islands and rocks in the river.
    pub river_islands: bool,
    /// Keep footprint is `2 * keep_half + 1` square; walls this tall.
    pub keep_half: i32,
    pub keep_height: i32,
    pub keep_hp: f32,
    /// Enemies appear on a ring this far from the keep.
    pub spawn_radius: f32,
    /// Iron and gold deposits on the surface (marked on the minimap).
    pub ore_nodes: bool,
    /// Plateaus, caves and waterfalls, by generation (see `TerrainGen::features`): 0 none,
    /// 1 as in 0.4.0, 2 as in 0.5.0 (overhangs), 3 as 2 plus varied ground, 4 mesas with
    /// caprock and rock bridges, lakes, more waterfalls), 5 as 4 plus pines, birches and autumn
    /// trees, 6 current (as 5 with sheer mesa cliffs: no caprock or caves under the rim).
    pub terrain_features: u8,
    /// Rivers besides the main one (0 to 3), crossing it, so they connect.
    pub extra_rivers: u8,
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self {
            half_chunks: 18,
            river_x: 130.0,
            river_amplitude: 58.0,
            river_wavelength: 720.0,
            river_half_width: 9.0,
            river_islands: true,
            keep_half: 2,
            keep_height: 6,
            keep_hp: 300.0,
            spawn_radius: 240.0,
            ore_nodes: true,
            terrain_features: 6,
            extra_rivers: 3,
        }
    }
}

impl WorldSettings {
    /// The default world for a match of `players`: the map grows with them, about the same
    /// land for each player (up to 2 players the usual 1152 blocks across, 3 1408, 4 1600, 5
    /// 1792, 6 1984, more 2048), its rivers in proportion.
    pub fn for_players(players: u8) -> Self {
        let d = Self::default();
        let half_chunks = if players <= 2 {
            d.half_chunks
        } else {
            // (Area in proportion to players: the side as the square root.)
            let k = (players as f32 / 2.0).sqrt();
            ((d.half_chunks as f32 * k).round() as i32).min(MAX_HALF_CHUNKS)
        };
        Self::scaled_to(half_chunks)
    }

    /// The default world made `half_chunks` across, its rivers in proportion.
    pub fn scaled_to(half_chunks: i32) -> Self {
        let d = Self::default();
        let s = half_chunks as f32 / d.half_chunks as f32;
        Self {
            half_chunks,
            river_x: d.river_x * s,
            river_amplitude: d.river_amplitude * s,
            river_wavelength: d.river_wavelength * s,
            spawn_radius: d.spawn_radius * s,
            ..d
        }
    }

    /// Every world before 0.2.0: 256 blocks across, a narrow river, a 3×3 keep.
    pub const LEGACY: WorldSettings = WorldSettings {
        half_chunks: 4,
        river_x: 42.0,
        river_amplitude: 16.0,
        river_wavelength: 170.0,
        river_half_width: 4.5,
        river_islands: false,
        keep_half: 1,
        keep_height: 4,
        keep_hp: 200.0,
        spawn_radius: 105.0,
        ore_nodes: false,
        terrain_features: 0,
        extra_rivers: 0,
    };

    /// World size in blocks (square).
    pub fn extent(&self) -> f32 {
        (self.half_chunks * 2 * vs_voxel::CHUNK_SIZE) as f32
    }

    /// World x/z of the minimum corner.
    pub fn origin(&self) -> (f32, f32) {
        (-self.extent() / 2.0, -self.extent() / 2.0)
    }

    /// A painted map stretched over this world.
    pub fn fit(&self, map: &BiomeMap) -> BiomeMap {
        BiomeMap { origin: self.origin(), extent: self.extent(), ..map.clone() }
    }

    /// Clamp to values the game can handle (hand-edited save files).
    pub fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { lo };
        Self {
            half_chunks: self.half_chunks.clamp(2, MAX_HALF_CHUNKS),
            river_x: f(self.river_x, -1000.0, 1000.0),
            river_amplitude: f(self.river_amplitude, 0.0, 100.0),
            river_wavelength: f(self.river_wavelength, 20.0, 2000.0),
            river_half_width: f(self.river_half_width, 1.0, 30.0),
            river_islands: self.river_islands,
            keep_half: self.keep_half.clamp(1, 4),
            keep_height: self.keep_height.clamp(3, 12),
            keep_hp: f(self.keep_hp, 10.0, 100_000.0),
            spawn_radius: f(self.spawn_radius, 30.0, self.half_chunks.clamp(2, MAX_HALF_CHUNKS) as f32 * 32.0 - 8.0),
            ore_nodes: self.ore_nodes,
            terrain_features: self.terrain_features.min(6),
            extra_rivers: self.extra_rivers.min(3),
        }
    }
}

/// Waves from one more brute to the next, once they've begun.
pub const BRUTE_EVERY: u32 = 2;

/// How tough the waves are. Chosen in the survival menu; saved with the game.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EnemySettings {
    /// Hit points of a wave-1 enemy.
    pub health: f32,
    /// Extra hit points per wave after the first.
    pub health_per_wave: f32,
    /// Walking speed, blocks per second.
    pub speed: f32,
    /// Enemies in the first wave.
    pub first_wave: u32,
    /// Extra enemies in each following wave.
    pub per_wave: u32,
    /// Damage per hit to workers and soldiers (the keep takes 1.5×).
    pub damage: f32,
    /// Hits a block takes per strike when enemies break walls and turrets.
    pub structure_damage: u8,
    /// First wave with archers (ranged enemies, every third one). 0: no archers.
    /// (Settings remembered by the menu from before archers get them; saves are migrated.)
    #[serde(default = "archers_default")]
    pub archers_from: u32,
    /// First wave with a brute (a big enemy), then one more every five waves. 0: no brutes.
    /// (Settings remembered by the menu from before brutes get them; saves are migrated.)
    #[serde(default = "brutes_default")]
    pub brutes_from: u32,
    /// A brute's health, as a multiple of an ordinary enemy's in its wave.
    #[serde(default = "brute_health_default")]
    pub brute_health: f32,
}

fn brutes_default() -> u32 {
    10
}

fn brute_health_default() -> f32 {
    12.0
}

fn archers_default() -> u32 {
    3
}

impl Default for EnemySettings {
    fn default() -> Self {
        Self { health: 6.0, health_per_wave: 2.0, speed: 4.6, first_wave: 8, per_wave: 5, damage: 3.0, structure_damage: 2, archers_from: 3, brutes_from: 10, brute_health: 12.0 }
    }
}

impl EnemySettings {
    /// The values every game used before enemy settings existed (save format < 0.1.0).
    pub const LEGACY: EnemySettings =
        EnemySettings { health: 4.0, health_per_wave: 1.0, speed: 3.0, first_wave: 8, per_wave: 4, damage: 2.0, structure_damage: 1, archers_from: 0, brutes_from: 0, brute_health: 12.0 };

    /// Named difficulty presets for the menu.
    pub fn presets() -> [(&'static str, EnemySettings); 3] {
        let normal = EnemySettings::default();
        [
            ("Easy", EnemySettings { health: 4.0, health_per_wave: 1.0, speed: 4.0, damage: 2.0, structure_damage: 1, first_wave: 6, per_wave: 4, archers_from: 4, brutes_from: 14, brute_health: 8.0 }),
            ("Normal", normal),
            ("Hard", EnemySettings { health: 9.0, health_per_wave: 3.0, speed: 5.4, damage: 4.0, structure_damage: 3, first_wave: 10, per_wave: 7, archers_from: 2, brutes_from: 7, brute_health: 16.0 }),
        ]
    }

    /// Clamp to values the game can handle (menu input, hand-edited save files).
    pub fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { lo };
        Self {
            health: f(self.health, 1.0, 500.0),
            health_per_wave: f(self.health_per_wave, 0.0, 100.0),
            speed: f(self.speed, 0.5, 8.0),
            first_wave: self.first_wave.clamp(1, 200),
            per_wave: self.per_wave.min(100),
            damage: f(self.damage, 0.0, 100.0),
            structure_damage: self.structure_damage.clamp(1, 20),
            archers_from: self.archers_from.min(1000),
            brutes_from: self.brutes_from.min(1000),
            brute_health: f(self.brute_health, 1.0, 100.0),
        }
    }

    pub fn wave_size(&self, wave: u32) -> u32 {
        self.first_wave + self.per_wave * wave.saturating_sub(1)
    }

    pub fn wave_hp(&self, wave: u32) -> f32 {
        self.health + self.health_per_wave * wave.saturating_sub(1) as f32
    }

    /// How many brutes (big, much tougher enemies) wave `wave` has: none before wave
    /// `brutes_from`, then one, and another every [`BRUTE_EVERY`] waves.
    pub fn brute_count(&self, wave: u32) -> u32 {
        if self.brutes_from == 0 || wave < self.brutes_from { 0 } else { 1 + (wave - self.brutes_from) / BRUTE_EVERY }
    }

    /// Is the `nth` enemy of wave `wave` (counting from 0) a brute? They come last.
    pub fn is_brute(&self, wave: u32, nth: u32) -> bool {
        nth >= self.wave_size(wave).saturating_sub(self.brute_count(wave))
    }

    /// Is the `nth` enemy of wave `wave` (counting from 0) an archer? Every third one is, from
    /// wave [`archers_from`](Self::archers_from) on.
    pub fn is_archer(&self, wave: u32, nth: u32) -> bool {
        self.archers_from > 0 && wave >= self.archers_from && nth % 3 == 2
    }
}

pub struct Preset {
    pub name: &'static str,
    pub description: &'static str,
    pub map: MapChoice,
}

pub fn blank_map() -> BiomeMap {
    BiomeMap::filled(MAP_CELLS, MAP_CELLS, Biome::Plains, MAP_ORIGIN, MAP_EXTENT)
}

/// Parse a map saved as digits (see [`BiomeMap::to_digits`]).
pub fn painted_from_digits(digits: &str) -> Option<BiomeMap> {
    BiomeMap::from_digits(MAP_CELLS, MAP_CELLS, digits, MAP_ORIGIN, MAP_EXTENT)
}

pub fn presets() -> Vec<Preset> {
    vec![
        Preset { name: "River Valley", description: "A big map: mesas and rock bridges, lakes, and four rivers that meet", map: MapChoice::RiverValley },
        Preset { name: "Highlands", description: "A hollow of meadow and woods ringed by mountains, a river cutting through to a tarn", map: MapChoice::Painted(highlands()) },
        Preset { name: "Lake Basin", description: "Open plains between two great lakes (with islets) joined by a river, a pond and a ridge of hills", map: MapChoice::Painted(lake_basin()) },
        Preset { name: "Deep Woods", description: "A clearing in thick forest between two crossing streams, with hills, glades and a pond", map: MapChoice::Painted(deep_woods()) },
        Preset { name: "Archipelago", description: "A big island for the keep in open sea, smaller islands to reach by boat", map: MapChoice::Painted(archipelago()) },
    ]
}

fn ring(m: &mut BiomeMap, inner: f32, outer: f32, b: Biome) {
    let c = MAP_CELLS as f32 / 2.0;
    for z in 0..MAP_CELLS as i32 {
        for x in 0..MAP_CELLS as i32 {
            let (dx, dz) = (x as f32 + 0.5 - c, z as f32 + 0.5 - c);
            let d = (dx * dx + dz * dz).sqrt();
            if d >= inner && d < outer {
                m.set(x, z, b);
            }
        }
    }
}

fn highlands() -> BiomeMap {
    let mut m = blank_map();
    ring(&mut m, 13.0, 21.0, Biome::Hills);
    ring(&mut m, 21.0, 99.0, Biome::Mountains);
    // Woods in the hollow and along the foot of the hills.
    for (x, z, r) in [(20, 44, 3), (44, 22, 3), (24, 18, 3), (46, 46, 2), (16, 30, 2)] {
        m.paint(x, z, r, Biome::Forest);
    }
    // Rises in the hollow, and a pocket of meadow high in the mountains.
    for (x, z, r) in [(28, 40, 2), (40, 30, 2)] {
        m.paint(x, z, r, Biome::Hills);
    }
    m.paint(8, 8, 3, Biome::Plains);
    m.paint(56, 8, 3, Biome::Forest);
    // The tarn the river runs through, with a beach.
    m.paint(42, 42, 3, Biome::Sand);
    m.paint(42, 42, 2, Biome::Water);
    // A second, high pond in the north-west.
    m.paint(22, 12, 2, Biome::Water);
    // A river from the north edge down through a gap in the mountains to the tarn, and out
    // to the south-east corner: a way through the ring for boats.
    river(&mut m, &[(37, 0), (38, 14), (40, 30), (42, 42), (52, 52), (63, 60)]);
    m
}

fn lake_basin() -> BiomeMap {
    let mut m = blank_map();
    for (x, z, r) in [(48, 14, 9), (14, 50, 9)] {
        m.paint(x, z, r + 2, Biome::Sand);
        m.paint(x, z, r, Biome::Water);
    }
    // An islet in each lake: one wooded, one a bare rise.
    m.paint(48, 14, 3, Biome::Forest);
    m.paint(14, 50, 2, Biome::Hills);
    // A third, smaller pond among the meadows.
    m.paint(50, 46, 4, Biome::Sand);
    m.paint(50, 46, 2, Biome::Water);
    for (x, z) in [(12, 12), (52, 52), (8, 30), (30, 56), (34, 30)] {
        m.paint(x, z, 5, Biome::Forest);
    }
    // A ridge of hills down the east side, with a mountain at its end.
    m.paint(56, 34, 4, Biome::Hills);
    m.paint(58, 26, 3, Biome::Hills);
    m.paint(60, 22, 2, Biome::Mountains);
    m.paint(6, 6, 3, Biome::Hills);
    // The lakes joined by a river round the north-west, with outflows to the map edges.
    river(&mut m, &[(63, 13), (48, 14), (30, 8), (16, 18), (14, 50), (14, 63)]);
    m
}

fn deep_woods() -> BiomeMap {
    let mut m = BiomeMap::filled(MAP_CELLS, MAP_CELLS, Biome::Forest, MAP_ORIGIN, MAP_EXTENT);
    // A stream running diagonally, off the centre.
    for i in 0..MAP_CELLS as i32 {
        m.paint(i, (i as f32 * 0.8 + 18.0) as i32, 1, Biome::Water);
    }
    m.paint(32, 32, 8, Biome::Plains);
    // Hills and a stony outcrop in the thick of it, glades, and a pond with a sandy bank.
    for (x, z, r) in [(10, 54, 4), (54, 10, 4), (50, 56, 3)] {
        m.paint(x, z, r, Biome::Hills);
    }
    m.paint(56, 6, 2, Biome::Mountains);
    for (x, z) in [(12, 14), (52, 36), (18, 38)] {
        m.paint(x, z, 3, Biome::Plains);
    }
    m.paint(44, 8, 3, Biome::Sand);
    m.paint(44, 8, 2, Biome::Water);
    // A second stream crossing the first, south of the clearing.
    river(&mut m, &[(0, 46), (20, 44), (40, 47), (63, 43)]);
    m
}

/// Islands in open water: a big one for the keep, smaller ones to reach by boat, each with its
/// own character, and a land bridge-free sea (the way between them is by water).
fn archipelago() -> BiomeMap {
    let mut m = BiomeMap::filled(MAP_CELLS, MAP_CELLS, Biome::Water, MAP_ORIGIN, MAP_EXTENT);
    // (x, z, radius, rim biome, heart biome)
    let isles = [
        (32, 32, 14, Biome::Plains, Biome::Forest),
        (12, 14, 8, Biome::Sand, Biome::Hills),
        (52, 12, 7, Biome::Sand, Biome::Forest),
        (50, 50, 8, Biome::Sand, Biome::Mountains),
        (12, 52, 7, Biome::Plains, Biome::Hills),
        (32, 6, 4, Biome::Sand, Biome::Plains),
        (58, 31, 4, Biome::Sand, Biome::Forest),
    ];
    for (x, z, r, rim, heart) in isles {
        m.paint(x, z, r + 1, Biome::Sand);
        m.paint(x, z, r, rim);
        m.paint(x, z, (r * 2 / 3).max(1), heart);
    }
    // Open meadow round the keep.
    m.paint(32, 32, 5, Biome::Plains);
    m
}

/// Paint a one-cell-wide river through `points` (edge to edge, never cutting corners, so it
/// stays connected for boats).
fn river(m: &mut BiomeMap, points: &[(i32, i32)]) {
    for w in points.windows(2) {
        let ((mut x, mut z), (x1, z1)) = (w[0], w[1]);
        m.set(x, z, Biome::Water);
        while (x, z) != (x1, z1) {
            // Step along whichever axis is further behind the straight line.
            let (dx, dz) = (x1 - x, z1 - z);
            if dx.abs() * (z1 - w[0].1).abs() >= dz.abs() * (x1 - w[0].0).abs() && dx != 0 {
                x += dx.signum();
            } else {
                z += dz.signum();
            }
            m.set(x, z, Biome::Water);
        }
    }
}

/// [`GameConfig`] in a form that serializes (for the network and files): painted maps as
/// their digit string.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ConfigWire {
    pub map: MapWire,
    pub enemies: EnemySettings,
    pub world: WorldSettings,
    #[serde(default)]
    pub players: u8,
    #[serde(default)]
    pub creative: bool,
    #[serde(default)]
    pub fog: bool,
    #[serde(default)]
    pub mode: MatchMode,
    #[serde(default)]
    pub teams: Vec<u8>,
    #[serde(default)]
    pub starts: Vec<Option<[i32; 2]>>,
    #[serde(default)]
    pub start_seed: u32,
    #[serde(default)]
    pub start: StartSettings,
    /// The game's rules (missing: standard).
    #[serde(default)]
    pub rules: crate::rules::Rules,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum MapWire {
    RiverValley,
    Painted(String),
}

impl From<&GameConfig> for ConfigWire {
    fn from(c: &GameConfig) -> Self {
        let map = match &c.map {
            MapChoice::RiverValley => MapWire::RiverValley,
            MapChoice::Painted(m) => MapWire::Painted(m.to_digits()),
        };
        Self { map, enemies: c.enemies, world: c.world, players: c.players, creative: c.creative, fog: c.fog, mode: c.mode, teams: c.teams.clone(), starts: c.starts.clone(), start_seed: c.start_seed, start: c.start, rules: c.rules.clone() }
    }
}

impl ConfigWire {
    /// Back to a config (settings clamped to sane values; a damaged map or rules the game can't
    /// run are an error).
    pub fn to_config(&self) -> Result<GameConfig, String> {
        self.rules.check().map_err(|why| format!("rules: {why}"))?;
        let map = match &self.map {
            MapWire::RiverValley => MapChoice::RiverValley,
            MapWire::Painted(d) => MapChoice::Painted(painted_from_digits(d).ok_or("damaged painted map")?),
        };
        Ok(GameConfig { map, enemies: self.enemies.sanitized(), world: self.world.sanitized(), players: self.players.min(8), creative: self.creative, fog: self.fog, mode: self.mode, teams: self.teams.iter().take(8).map(|t| (*t).min(8)).collect(), starts: self.starts.iter().take(8).copied().collect(), start_seed: self.start_seed, start: self.start.sanitized(), rules: self.rules.clone() })
    }
}
