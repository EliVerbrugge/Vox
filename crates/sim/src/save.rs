//! Save games: a snapshot of the simulation as JSON.
//!
//! The generated world is reproducible from the map choice, so a save stores the map plus every
//! block changed since generation, then the units, buildings, jobs, orders and counters. Loading
//! builds a fresh game on the same map and replaces its state with the saved one. Transient
//! state (paths, the job a worker was halfway through, cooldowns) is not kept: units start
//! idle and pick their work up again.

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_combat::Health;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, NetId, NetIds, Position, Time};
use vs_economy::ResourceId;
use vs_jobs::JobBoard;
use vs_physics::CharacterBody;
use vs_voxel::{BlockId, VoxelWorld};

use crate::buildings::{Building, BuildingKind, Farm};
use crate::enemy::{Enemy, WavePhase, Waves};
use crate::keep::Keep;
use crate::maps::{GameConfig, MapChoice};
use crate::military::{Friendly, Selectable, Soldier};
use crate::orders::{Order, Orders};
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::resources::Stockpile;
use crate::storage::Store;
use crate::rng::Rng;
use crate::stats::GameStats;
use crate::workers::{Jobs, WorkJob, Worker, WorkerOrders};
use crate::world::Forest;

/// The game version that writes save files (semver, from the `vs-game` crate version).
///
/// Rules (see `AGENTS.md`, "Save games"): a patch release never changes the save format. A
/// release that does bumps the minor version (major after 1.0) and adds an entry to
/// [`MIGRATIONS`] that upgrades older files. Saves from newer major/minor versions are refused.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A `major.minor.patch` version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        // Ignore pre-release/build suffixes ("0.2.0-dev", "1.0.0+abc").
        let core = s.split(['-', '+']).next()?;
        let mut it = core.split('.').map(|p| p.parse::<u32>().ok());
        let v = Version { major: it.next()??, minor: it.next()??, patch: it.next()?? };
        it.next().is_none().then_some(v)
    }

    pub fn current() -> Self {
        Self::parse(VERSION).expect("crate version is semver")
    }

    /// Same format generation: only the patch number may differ.
    fn format(self) -> (u32, u32) {
        (self.major, self.minor)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

type Migration = fn(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>;

/// Upgrades, oldest first: each one turns any older file into the format of its version.
/// Never edit or remove an entry once released; add a new one instead.
pub const MIGRATIONS: &[((u32, u32, u32), Migration)] =
    &[((0, 1, 0), migrate_to_0_1_0), ((0, 2, 0), migrate_to_0_2_0), ((0, 3, 0), migrate_to_0_3_0), ((0, 4, 0), migrate_to_0_4_0), ((0, 5, 0), migrate_to_0_5_0), ((0, 6, 0), migrate_to_0_6_0), ((0, 7, 0), migrate_to_0_7_0), ((0, 8, 0), migrate_to_0_8_0), ((0, 9, 0), migrate_to_0_9_0), ((0, 10, 0), migrate_to_0_10_0), ((0, 11, 0), migrate_to_0_11_0), ((0, 12, 0), migrate_to_0_12_0), ((0, 13, 0), migrate_to_0_13_0), ((0, 14, 0), migrate_to_0_14_0), ((0, 15, 0), migrate_to_0_15_0), ((0, 16, 0), migrate_to_0_16_0), ((0, 17, 0), migrate_to_0_17_0), ((0, 18, 0), migrate_to_0_18_0), ((0, 19, 0), migrate_to_0_19_0), ((0, 20, 0), migrate_to_0_20_0), ((0, 21, 0), migrate_to_0_21_0)];

/// 0.21.0: fog of war became a choice (off unless asked for). Older games were all played
/// under it, so they keep it.
fn migrate_to_0_21_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    save.entry("fog").or_insert(true.into());
    Ok(())
}

/// 0.20.0: structure kinds of the rules' own (a building's `structure`), and buildings'
/// numbers from the rules (costs, room, capacity, harvests). Older games' buildings are the
/// game's own kinds and older rules gave none of these numbers, so the standard ones apply:
/// nothing to change.
fn migrate_to_0_20_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.19.0: buildings' footprints from the rules (a building's `size` when it isn't its kind's;
/// rules' structure kinds with a footprint). Older games' buildings have their kind's
/// footprint, which a building without a size gets; older rules have none: nothing to change.
fn migrate_to_0_19_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.18.0: neutrals (rules with camps and roamers; the camps and roamers of a game, `camps`;
/// guards' camps). Older games had none: nothing to change. (A game saved before its first tick
/// places its camps when it's loaded, as it would have.)
fn migrate_to_0_18_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.17.0: kinds of units of the rules' own. A unit kind in the rules has a role, mobility, a
/// training cost and a look, and the rules can say what waves are made of; units save their
/// kind when it isn't the game's own. 0.16.0 rule sets had only the game's own kinds, which
/// get the standard role, mobility, cost and look (what they had); no wave table (as before).
fn migrate_to_0_17_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let Some(units) = save.get_mut("rules").and_then(|r| r.get_mut("units")).and_then(|u| u.as_array_mut()) else { return Ok(()) };
    let standard = serde_json::to_value(crate::rules::Rules::standard()).map_err(|e| e.to_string())?;
    let std_units = standard["units"].as_array().cloned().unwrap_or_default();
    for u in units {
        let Some(obj) = u.as_object_mut() else { continue };
        let id = obj.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
        let Some(std) = std_units.iter().find(|s| s["id"] == id.as_str()) else { return Err(format!("unit kind {id} in a 0.16 rule set")) };
        for field in ["role", "mobile", "cost", "look"] {
            obj.entry(field).or_insert_with(|| std[field].clone());
        }
    }
    Ok(())
}

/// 0.16.0: game rules (`rules`: the kinds of units and structures and their numbers, the
/// host's choice). Older games played the standard rules, which is what a save without them
/// gets: nothing to change.
fn migrate_to_0_16_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.15.0: refunds. Buildings destroyed are taken down by workers and refund three quarters of
/// their cost as they go (a building being taken down saves that, `demolishing`); built blocks
/// taken down give three in four back. Older games had nobody taking anything down that way
/// (their take-down digs simply carry on, yielding as they did): nothing to change.
fn migrate_to_0_15_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.14.0: archers (soldiers with `archer` set; older builds would load them as swordsmen).
/// Older games had none: nothing to change.
fn migrate_to_0_14_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.13.0: worlds up to 64 chunks across (bigger matches get bigger maps; older builds would
/// clamp the size and make a different world). Older games' sizes are within the old limit:
/// nothing to change.
fn migrate_to_0_13_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.12.0: terrain generation 6 (sheer mesa cliffs) for new games, and goods brought to
/// builders working far from storage (a new kind of job). Older games keep their generation
/// (it's saved) and had no such jobs: nothing to change.
fn migrate_to_0_12_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.11.0: ladders fixed to a block's face (four new blocks, one per facing), any height.
/// Older games' ladders stay the first kind (leaning on the solid block beside them), which
/// still works: nothing to change.
fn migrate_to_0_11_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.10.0: brutes (a big enemy from a chosen wave on), a 4×4 dock and a 7×7 fortress. Older
/// games had no brutes: `brutes_from` 0, and no brute units (`brute` defaults to false).
fn migrate_to_0_10_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    if let Some(e) = save.get_mut("enemy_settings").and_then(|e| e.as_object_mut()) {
        e.entry("brutes_from").or_insert(0.into());
        e.entry("brute_health").or_insert(12.0.into());
    }
    Ok(())
}

/// 0.9.0: supply routes, town centers and fortresses. Older games had no routes (no `route` on
/// buildings) and no fortress guns (an empty `guns` list): what the defaults give.
fn migrate_to_0_9_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.8.0: house and windmill upgrades, naval turrets. Older games had none: buildings' new
/// `upgraded`/`upgrading` flags default to false, which is what they were.
fn migrate_to_0_8_0(_save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    Ok(())
}

/// 0.7.0: multiplayer games (a keep per player). Older games had one player, who owned
/// everything: what an empty `other_players` list and a missing `owner` mean.
fn migrate_to_0_7_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    save.entry("other_players").or_insert(serde_json::Value::Array(Vec::new()));
    Ok(())
}

/// 0.6.0: creative games (no enemies) and terrain generation 4 (mesas, rock bridges, lakes). Older
/// games were never creative; their worlds keep the generation they were saved with.
fn migrate_to_0_6_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    save.entry("creative").or_insert(false.into());
    Ok(())
}

/// 0.5.0: terrain features became a generation number (0.4.0 worlds are generation 1: their
/// caves and waterfalls must come out exactly as before), maps gained extra rivers, and waves
/// gained archers.
fn migrate_to_0_5_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let world = save.get_mut("world").and_then(|w| w.as_object_mut()).ok_or("save has no world settings")?;
    let style = match world.get("terrain_features") {
        Some(serde_json::Value::Bool(true)) => 1,
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        _ => 0,
    };
    world.insert("terrain_features".into(), style.into());
    world.entry("extra_rivers").or_insert(0.into());
    // Older games had no archers.
    if let Some(e) = save.get_mut("enemy_settings").and_then(|e| e.as_object_mut()) {
        e.entry("archers_from").or_insert(0.into());
    }
    Ok(())
}

/// 0.4.0: plateaus, caves and waterfalls. Older worlds were generated without them.
fn migrate_to_0_4_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let world = save.get_mut("world").and_then(|w| w.as_object_mut()).ok_or("save has no world settings")?;
    world.entry("terrain_features").or_insert(false.into());
    Ok(())
}

/// 0.3.0: surface ore deposits, and goods stored in places (keep cellar, camps, pallets).
/// Older worlds were generated without deposits.
fn migrate_to_0_3_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let world = save.get_mut("world").and_then(|w| w.as_object_mut()).ok_or("save has no world settings")?;
    world.entry("ore_nodes").or_insert(false.into());
    // Goods used to be one global stockpile: it all moves into the keep's cellar (over its
    // capacity if need be; build pallets to make room). Nothing is waiting for delivery yet.
    let stock = save.get("stock").cloned().unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    save.entry("keep_store").or_insert(stock);
    save.entry("demands").or_insert(serde_json::Value::Array(Vec::new()));
    Ok(())
}

/// 0.2.0: world shape and keep size became settings (new games: twice the size, wide rivers,
/// a bigger keep), and the keep gained levels, with electricity behind level 2. Older games
/// keep their small world and keep, and keep electricity.
fn migrate_to_0_2_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let legacy = crate::maps::WorldSettings::LEGACY;
    save.entry("world").or_insert(serde_json::to_value(legacy).map_err(|e| e.to_string())?);
    save.entry("keep_level").or_insert(crate::keep::ELECTRICITY_LEVEL.into());
    save.entry("keep_max_hp").or_insert(legacy.keep_hp.into());
    Ok(())
}

/// 0.1.0: enemy settings became part of a game. Older games keep the enemies they had.
fn migrate_to_0_1_0(save: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let legacy = serde_json::to_value(crate::maps::EnemySettings::LEGACY).map_err(|e| e.to_string())?;
    save.entry("enemy_settings").or_insert(legacy);
    Ok(())
}

/// The version a save file was written by. Files from before versioning by semver carry a
/// plain number `n`; they count as `0.0.n`.
fn version_of(save: &serde_json::Value) -> Result<Version, String> {
    match save.get("version") {
        Some(serde_json::Value::String(s)) => Version::parse(s).ok_or_else(|| format!("unreadable version \"{s}\"")),
        Some(serde_json::Value::Number(n)) => Ok(Version { major: 0, minor: 0, patch: n.as_u64().unwrap_or(0) as u32 }),
        _ => Err("no version field".into()),
    }
}

/// Bring a save file (as JSON) up to the current format.
pub fn upgrade(mut save: serde_json::Value) -> Result<serde_json::Value, String> {
    let from = version_of(&save)?;
    let current = Version::current();
    if from.format() > current.format() {
        return Err(format!("it was made by a newer version of the game ({from}); this is {current}"));
    }
    let obj = save.as_object_mut().ok_or("not a save file")?;
    for &((major, minor, patch), migrate) in MIGRATIONS {
        let to = Version { major, minor, patch };
        if from < to && to <= current {
            migrate(obj).map_err(|e| format!("upgrading to {to} failed: {e}"))?;
        }
    }
    obj.insert("version".into(), VERSION.into());
    Ok(save)
}

type P3 = [i32; 3];
type F3 = [f32; 3];

#[derive(Serialize, Deserialize)]
pub struct SaveGame {
    pub version: String,
    map: SavedMap,
    enemy_settings: crate::maps::EnemySettings,
    world: crate::maps::WorldSettings,
    /// Creative mode (no enemies).
    #[serde(default)]
    creative: bool,
    /// Fog of war (0.21.0).
    #[serde(default)]
    fog: bool,
    /// How the match is won (0.7.0).
    #[serde(default)]
    mode: crate::maps::MatchMode,
    /// Alliances (0.10.0; older matches had none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    teams: Vec<u8>,
    /// Where players chose to start, and the shuffle of start sites (0.10.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    starts: Vec<Option<[i32; 2]>>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    start_seed: u32,
    /// Open trade offers between players, with the goods they hold (0.10.0).
    #[serde(default, skip_serializing_if = "offers_empty")]
    offers: crate::exchange::Offers,
    /// The game's rules (0.16.0; left out when standard, which older games played).
    #[serde(default, skip_serializing_if = "is_standard_rules")]
    rules: crate::rules::Rules,
    /// Neutral camps and roamers sent (0.18.0; older games had none).
    #[serde(default, skip_serializing_if = "no_camps")]
    camps: crate::neutrals::Camps,
    keep_level: u8,
    #[serde(default)]
    keep_upgrading: Option<f32>,
    keep_max_hp: f32,
    tick: u64,
    rng: u32,
    last_net_id: u32,
    stock: Vec<u32>,
    produced: Vec<u32>,
    keep_hp: f32,
    wave: u32,
    phase: WavePhase,
    stats: GameStats,
    recall: bool,
    orders: Vec<Order>,
    last_order_id: u32,
    jobs: Vec<SavedJob>,
    /// Every block changed since the world was generated: position and block id.
    blocks: Vec<(P3, u16)>,
    workers: Vec<SavedUnit>,
    soldiers: Vec<SavedUnit>,
    enemies: Vec<SavedUnit>,
    /// Dynamite charges placed (0.10.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    charges: Vec<SavedCharge>,
    buildings: Vec<SavedBuilding>,
    /// Goods in the keep's cellar, per resource in `resources::ALL` order.
    keep_store: Vec<u32>,
    demands: Vec<SavedDemand>,
    #[serde(default)]
    carts: Vec<SavedCart>,
    #[serde(default)]
    boats: Vec<SavedBoat>,
    /// Water cells waiting to flow (`water::WaterSim`).
    #[serde(default)]
    water: Vec<P3>,
    /// Recent trading (prices at the trading posts).
    #[serde(default)]
    market: crate::trade::Market,
    /// Turret upgrades bought at the workshop.
    #[serde(default)]
    turret_upgrades: crate::workshop::TurretUpgrades,
    /// Player 0's muster point (older games had none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    muster: Option<[i32; 2]>,
    /// Players after the first (0.7.0): a multiplayer game. Player 0's share is the fields above.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    other_players: Vec<SavedPlayer>,
}

/// One player's keep, goods, orders and jobs (players after the first; see `SaveGame`).
#[derive(Serialize, Deserialize)]
struct SavedPlayer {
    keep_level: u8,
    keep_upgrading: Option<f32>,
    keep_max_hp: f32,
    keep_hp: f32,
    stock: Vec<u32>,
    produced: Vec<u32>,
    stats: GameStats,
    recall: bool,
    orders: Vec<Order>,
    last_order_id: u32,
    jobs: Vec<SavedJob>,
    keep_store: Vec<u32>,
    turret_upgrades: crate::workshop::TurretUpgrades,
    /// Their wave count and phase (0.7.0).
    #[serde(default)]
    waves: Option<Waves>,
    /// Where fighters trained at their keep muster (older games had no muster point).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    muster: Option<[i32; 2]>,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn no_camps(c: &crate::neutrals::Camps) -> bool {
    c.list.is_empty() && c.roams.is_empty()
}

fn is_standard_rules(r: &crate::rules::Rules) -> bool {
    *r == crate::rules::Rules::standard()
}

fn offers_empty(o: &crate::exchange::Offers) -> bool {
    o.open.is_empty() && o.next_id == 0
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize)]
struct SavedCart {
    id: u32,
    pos: F3,
    cargo: Option<(u8, u32)>,
    /// A trade cart's post and market (0.6.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trader: Option<crate::markets::Trader>,
    /// The player it belongs to (0.7.0; older saves: player 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
}

#[derive(Serialize, Deserialize)]
struct SavedBoat {
    id: u32,
    pos: F3,
    cargo: Vec<u32>,
    /// The player it belongs to (0.7.0; older saves: player 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
}

#[derive(Serialize, Deserialize)]
struct SavedDemand {
    id: u32,
    site: P3,
    radius: i32,
    needs: Vec<u32>,
    total: Vec<u32>,
    action: crate::storage::DemandAction,
    group: u32,
    /// The player it belongs to (0.7.0; older saves: player 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
}

fn is_true(b: &bool) -> bool {
    *b
}

fn yes() -> bool {
    true
}

fn store_items(s: &Store) -> Vec<u32> {
    stock_items(&s.items)
}

fn stock_items(s: &vs_economy::Stock) -> Vec<u32> {
    crate::resources::ALL.iter().map(|(r, _)| s.get(*r)).collect()
}

fn items_stock(v: &[u32]) -> vs_economy::Stock {
    let mut s = vs_economy::Stock::default();
    for (i, (r, _)) in crate::resources::ALL.iter().enumerate() {
        s.add(*r, v.get(i).copied().unwrap_or(0));
    }
    s
}

#[derive(Serialize, Deserialize)]
enum SavedMap {
    RiverValley,
    /// The painted biome map, as digits.
    Painted(String),
}

#[derive(Serialize, Deserialize)]
enum SavedWork {
    Dig(P3),
    Chop(usize),
    Build(P3, u16),
    Construct(P3, u16),
    Harvest(P3),
    Supply(u32, u8, u32),
    Smith(P3),
    Bring(u32, u8, u32),
}

#[derive(Serialize, Deserialize)]
struct SavedJob {
    group: u32,
    work: SavedWork,
    site: F3,
}

/// A placed dynamite charge.
#[derive(Serialize, Deserialize)]
struct SavedCharge {
    id: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
    at: P3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fuse: Option<f32>,
    /// Its goods were brought (saves from before charges were made by workers: all were).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    armed: bool,
}

#[derive(Serialize, Deserialize)]
struct SavedUnit {
    id: u32,
    pos: F3,
    hp: f32,
    max_hp: f32,
    #[serde(default)]
    carrying: Option<(u8, u32)>,
    #[serde(default)]
    sheltered: bool,
    /// Soldiers: the spot they defend.
    #[serde(default)]
    guard: Option<F3>,
    /// Enemies and soldiers: an archer (ranged; soldiers from 0.14.0).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    archer: bool,
    /// Enemies: a brute (0.10.0; older games had none).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    brute: bool,
    /// The player it belongs to (0.7.0; older saves: player 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
    /// Its kind's id in the game's rules (0.17.0), when it isn't the game's own kind its other
    /// fields say (a worker; a soldier or archer; an enemy, archer or brute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// A neutral camp's guard: its camp (its post is `guard`) (0.18.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camp: Option<u16>,
}

#[derive(Serialize, Deserialize)]
struct SavedBuilding {
    id: u32,
    kind: BuildingKind,
    origin: P3,
    blocks: Vec<(P3, u16)>,
    complete: bool,
    #[serde(default)]
    farm: Option<(f32, bool)>,
    /// Materials delivered (older saves: always, materials were paid up front).
    #[serde(default = "yes")]
    supplied: bool,
    /// Goods on it, per resource in `resources::ALL` order (camps and pallets).
    #[serde(default)]
    store: Option<Vec<u32>>,
    /// A turret ruin waiting to be rebuilt or cleared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ruined: bool,
    /// A blacksmith's smiths, iron on hand and order (0.6.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forge: Option<crate::forge::Forge>,
    /// The player it belongs to (0.7.0; older saves: player 0).
    /// Its footprint when the rules gave it another than its kind's (0.19.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<[i32; 2]>,
    /// The rules' own structure kind it is (its id), if one of those (0.20.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    structure: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    owner: u8,
    /// A house or windmill upgraded, or being upgraded (0.8.0).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    upgraded: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    upgrading: bool,
    /// The supply route from this store, if any (0.9.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<crate::routes::Route>,
    /// A fortress's gun ids (0.9.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    guns: Vec<u32>,
    /// Being taken down, and what's been refunded of it so far (0.15.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    demolishing: Option<crate::world_edits::Demolishing>,
}

fn p3(p: IVec3) -> P3 {
    [p.x, p.y, p.z]
}

fn iv(p: P3) -> IVec3 {
    IVec3::new(p[0], p[1], p[2])
}

fn f3(p: Vec3) -> F3 {
    [p.x, p.y, p.z]
}

fn v3(p: F3) -> Vec3 {
    Vec3::new(p[0], p[1], p[2])
}

/// Snapshot the running game.
pub fn save(world: &mut World) -> SaveGame {
    let map = match &world.resource::<GameConfig>().map {
        MapChoice::RiverValley => SavedMap::RiverValley,
        MapChoice::Painted(m) => SavedMap::Painted(m.to_digits()),
    };
    let enemies = world.resource::<GameConfig>().enemies;
    let waves = &world.resource::<PerPlayer<Waves>>()[PlayerId(0)];
    let (wave, phase) = (waves.wave, waves.phase);
    let players = crate::players::count(world);
    let first = save_player(world, PlayerId(0));
    let other_players = (1..players).map(|p| save_player(world, PlayerId(p as u8))).collect();
    let mut save = SaveGame {
        version: VERSION.into(),
        map,
        enemy_settings: enemies,
        creative: world.resource::<GameConfig>().creative,
        fog: world.resource::<GameConfig>().fog,
        mode: world.resource::<GameConfig>().mode,
        teams: world.resource::<GameConfig>().teams.clone(),
        starts: world.resource::<GameConfig>().starts.clone(),
        start_seed: world.resource::<GameConfig>().start_seed,
        offers: world.resource::<crate::exchange::Offers>().clone(),
        rules: world.resource::<GameConfig>().rules.clone(),
        camps: world.resource::<crate::neutrals::Camps>().clone(),
        world: world.resource::<GameConfig>().world,
        keep_level: first.keep_level,
        keep_upgrading: first.keep_upgrading,
        keep_max_hp: first.keep_max_hp,
        tick: world.resource::<Time>().tick,
        rng: world.resource::<Rng>().state(),
        last_net_id: world.resource::<NetIds>().last(),
        stock: first.stock,
        produced: first.produced,
        keep_hp: first.keep_hp,
        wave,
        phase,
        stats: first.stats,
        recall: first.recall,
        orders: first.orders,
        last_order_id: first.last_order_id,
        jobs: first.jobs,
        blocks: world.resource::<VoxelWorld>().changes().map(|(p, b)| (p3(p), b.0)).collect(),
        workers: Vec::new(),
        soldiers: Vec::new(),
        enemies: Vec::new(),
        charges: Vec::new(),
        buildings: Vec::new(),
        keep_store: first.keep_store,
        demands: Vec::new(),
        carts: Vec::new(),
        boats: Vec::new(),
        water: world.resource::<crate::water::WaterSim>().active.iter().map(|&(x, y, z)| [x, y, z]).collect(),
        market: world.resource::<crate::trade::Market>().clone(),
        turret_upgrades: first.turret_upgrades,
        muster: first.muster,
        other_players,
    };
    let owner_of = |o: Option<&Owner>| o.map_or(0, |o| o.0.0);
    let unit = |id: &NetId, body: &CharacterBody, h: &Health, o: Option<&Owner>| SavedUnit {
        id: id.0,
        pos: f3(body.position),
        hp: h.hp,
        max_hp: h.max,
        carrying: None,
        sheltered: false,
        guard: None,
        archer: false,
        brute: false,
        owner: owner_of(o),
        kind: None,
        camp: None,
    };
    // A unit's kind id, unless it's `own` (the game's own kind its other fields say).
    let book = world.resource::<crate::rules::RuleBook>().clone();
    let kind_id = |k: crate::rules::Kind, own: u16| (k.0 != own).then(|| book.kind(k).id.clone());
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Worker, Option<&Owner>)>();
    for (id, body, h, w, o) in q.iter(world) {
        save.workers.push(SavedUnit { carrying: w.carrying.map(|(r, n)| (r.0, n)), sheltered: w.sheltered, kind: kind_id(w.kind, book.ids.worker), ..unit(id, body, h, o) });
    }
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Soldier, Option<&Owner>)>();
    save.soldiers = q
        .iter(world)
        .map(|(id, body, h, s, o)| SavedUnit { guard: s.guard.map(f3), archer: s.archer, kind: kind_id(s.kind, if s.archer { book.ids.archer } else { book.ids.soldier }), ..unit(id, body, h, o) })
        .collect();
    // (An enemy's `owner` is whose wave it came in.)
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Enemy, Option<&crate::enemy::WaveOf>, Option<&crate::neutrals::Guard>)>();
    {
        let mut cq = world.query::<(&NetId, &crate::dynamite::Charge, &crate::players::Owner)>();
        let mut charges: Vec<SavedCharge> = cq.iter(world).map(|(id, c, o)| SavedCharge { id: id.0, owner: o.0.0, at: c.at.to_array(), fuse: c.fuse, armed: c.armed }).collect();
        charges.sort_by_key(|c| c.id);
        save.charges = charges;
    }
    save.enemies = q
        .iter(world)
        .map(|(id, body, h, e, w, g)| {
            let own = if e.big { book.ids.brute } else if e.ranged { book.ids.enemy_archer } else { book.ids.enemy };
            SavedUnit { archer: e.ranged, brute: e.big, owner: w.map_or(0, |w| w.0.0), kind: kind_id(e.kind, own), camp: g.map(|g| g.camp), guard: g.map(|g| f3(g.post)), ..unit(id, body, h, None) }
        })
        .collect();
    let mut q = world.query::<(&NetId, &Building, Option<&Farm>, Option<&Store>, Has<crate::turrets::Ruin>, Option<&crate::forge::Forge>, Option<&Owner>, Option<&crate::routes::Route>, Option<&crate::world_edits::Demolishing>)>();
    save.buildings = q
        .iter(world)
        .map(|(id, b, farm, store, ruined, forge, o, route, demolishing)| SavedBuilding {
            size: (b.size != [0, 0]).then_some(b.size),
            structure: b.structure.map(|s| book.structure(s).id.clone()),
            demolishing: demolishing.cloned(),
            route: route.cloned(),
            owner: owner_of(o),
            id: id.0,
            kind: b.kind,
            origin: p3(b.origin),
            blocks: b.blocks.iter().map(|(p, blk)| (p3(*p), blk.0)).collect(),
            complete: b.complete,
            farm: farm.map(|f| (f.growth, f.harvest_posted)),
            supplied: b.supplied,
            store: store.map(store_items),
            ruined,
            forge: forge.cloned(),
            upgraded: b.upgraded,
            upgrading: b.upgrading,
            guns: b.guns.iter().map(|g| g.0).collect(),
        })
        .collect();
    // Query order is storage order; sort so equal games give equal files.
    for list in [&mut save.workers, &mut save.soldiers, &mut save.enemies] {
        list.sort_by_key(|u| u.id);
    }
    save.buildings.sort_by_key(|b| b.id);
    let mut q = world.query::<(&NetId, &crate::storage::Demand, Option<&Owner>)>();
    save.demands = q
        .iter(world)
        .map(|(id, d, o)| SavedDemand {
            owner: owner_of(o),
            id: id.0,
            site: p3(d.site),
            radius: d.radius,
            needs: stock_items(&d.needs),
            total: stock_items(&d.total),
            action: d.action,
            group: d.group,
        })
        .collect();
    save.demands.sort_by_key(|d| d.id);
    let mut q = world.query::<(&NetId, &CharacterBody, &crate::transport::Cart, Option<&crate::markets::Trader>, Option<&Owner>)>();
    save.carts = q
        .iter(world)
        .map(|(id, b, c, t, o)| SavedCart { id: id.0, pos: f3(b.position), cargo: c.cargo.map(|(r, n)| (r.0, n)), trader: t.cloned(), owner: owner_of(o) })
        .collect();
    save.carts.sort_by_key(|c| c.id);
    let mut q = world.query::<(&NetId, &Position, &crate::transport::Boat, Option<&Owner>)>();
    save.boats = q.iter(world).map(|(id, p, b, o)| SavedBoat { id: id.0, pos: f3(p.0), cargo: stock_items(&b.cargo), owner: owner_of(o) }).collect();
    save.boats.sort_by_key(|b| b.id);
    save
}

/// One player's keep, goods, orders and jobs.
fn save_player(world: &mut World, p: PlayerId) -> SavedPlayer {
    let keep = world.resource::<PerPlayer<Keep>>()[p].clone();
    let (stock, produced) = world.resource::<PerPlayer<Stockpile>>()[p].amounts();
    let orders = &world.resource::<PerPlayer<Orders>>()[p];
    let (orders, last_order_id) = (orders.list.clone(), orders.last_id());
    let jobs = world.resource::<PerPlayer<Jobs>>()[p]
        .board
        .iter()
        .map(|(_, j)| SavedJob {
            group: j.group,
            work: match j.data {
                WorkJob::Dig(p) => SavedWork::Dig(p3(p)),
                WorkJob::Chop(i) => SavedWork::Chop(i),
                WorkJob::Build(p, b) => SavedWork::Build(p3(p), b.0),
                WorkJob::Construct(p, b) => SavedWork::Construct(p3(p), b.0),
                WorkJob::Harvest(p) => SavedWork::Harvest(p3(p)),
                WorkJob::Supply(d, r, n) => SavedWork::Supply(d.0, r.0, n),
                WorkJob::Smith(p) => SavedWork::Smith(p3(p)),
                WorkJob::Bring(d, r, n) => SavedWork::Bring(d.0, r.0, n),
            },
            site: f3(j.site),
        })
        .collect();
    let mut q = world.query_filtered::<(&Store, &Owner), With<crate::keep::KeepBuilding>>();
    let keep_store = q.iter(world).find(|(_, o)| o.0 == p).map(|(s, _)| store_items(s)).unwrap_or_default();
    SavedPlayer {
        keep_level: keep.level,
        keep_upgrading: keep.upgrading,
        keep_max_hp: keep.max_hp,
        keep_hp: keep.hp,
        stock,
        produced,
        stats: world.resource::<PerPlayer<GameStats>>()[p].clone(),
        recall: world.resource::<PerPlayer<WorkerOrders>>()[p].recall,
        orders,
        last_order_id,
        jobs,
        keep_store,
        turret_upgrades: world.resource::<PerPlayer<crate::workshop::TurretUpgrades>>()[p],
        waves: Some(world.resource::<PerPlayer<Waves>>()[p].clone()),
        muster: keep.muster.map(|m| m.to_array()),
    }
}

/// Put one player's saved keep, goods, orders and jobs back.
fn load_player(world: &mut World, p: PlayerId, s: &SavedPlayer) {
    world.resource_mut::<PerPlayer<Stockpile>>()[p] = Stockpile::restore(&s.stock, &s.produced);
    {
        let mut keeps = world.resource_mut::<PerPlayer<Keep>>();
        let keep = &mut keeps[p];
        keep.hp = s.keep_hp;
        keep.max_hp = s.keep_max_hp.max(1.0);
        keep.level = s.keep_level.clamp(1, crate::keep::MAX_LEVEL);
        keep.upgrading = s.keep_upgrading;
        keep.muster = s.muster.map(vs_core::glam::IVec2::from_array);
    }
    world.resource_mut::<PerPlayer<GameStats>>()[p] = s.stats.clone();
    world.resource_mut::<PerPlayer<WorkerOrders>>()[p].recall = s.recall;
    world.resource_mut::<PerPlayer<Orders>>()[p] = Orders::restore(s.orders.clone(), s.last_order_id);
    world.resource_mut::<PerPlayer<crate::workshop::TurretUpgrades>>()[p] = s.turret_upgrades;
    if let Some(w) = &s.waves {
        world.resource_mut::<PerPlayer<Waves>>()[p] = w.clone();
    }
    load_jobs(world, p, &s.jobs);
    let mut q = world.query_filtered::<(&mut Store, &Owner), With<crate::keep::KeepBuilding>>();
    if let Some((mut cellar, _)) = q.iter_mut(world).find(|(_, o)| o.0 == p) {
        cellar.items = items_stock(&s.keep_store);
    }
}

/// Put a player's saved job board back.
fn load_jobs(world: &mut World, p: PlayerId, saved: &[SavedJob]) {
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[p];
        let forest = world.resource::<Forest>();
        let mut board = JobBoard::default();
        for j in saved {
            let work = match j.work {
                SavedWork::Dig(p) => WorkJob::Dig(iv(p)),
                SavedWork::Chop(i) if i < forest.trees.len() => WorkJob::Chop(i),
                SavedWork::Chop(_) => continue,
                SavedWork::Build(p, b) => WorkJob::Build(iv(p), BlockId(b)),
                SavedWork::Construct(p, b) => WorkJob::Construct(iv(p), BlockId(b)),
                SavedWork::Harvest(p) => WorkJob::Harvest(iv(p)),
                SavedWork::Supply(d, r, n) => WorkJob::Supply(NetId(d), ResourceId(r as _), n),
                SavedWork::Smith(p) => WorkJob::Smith(iv(p)),
                SavedWork::Bring(d, r, n) => WorkJob::Bring(NetId(d), ResourceId(r as _), n),
            };
            board.post_in(j.group, work, v3(j.site));
        }
        jobs.board = board;
        jobs.rebuild_reserved(forest);
    });
}

pub fn to_json(world: &mut World) -> String {
    serde_json::to_string(&save(world)).unwrap_or_default()
}

/// The map a save file was played on, without loading it.
pub fn config_of(save: &SaveGame) -> Result<GameConfig, String> {
    save.rules.check().map_err(|why| format!("this save's rules can't be played: {why}"))?;
    let map = match &save.map {
        SavedMap::RiverValley => MapChoice::RiverValley,
        SavedMap::Painted(d) => MapChoice::Painted(crate::maps::painted_from_digits(d).ok_or("damaged map in save file")?),
    };
    let players = (1 + save.other_players.len()).min(crate::players::MAX_PLAYERS) as u8;
    Ok(GameConfig { map, enemies: save.enemy_settings.sanitized(), world: save.world.sanitized(), players, creative: save.creative, fog: save.fog, mode: save.mode, teams: save.teams.clone(), starts: save.starts.clone(), start_seed: save.start_seed, start: Default::default(), rules: save.rules.clone() })
}

/// Read a save file's JSON, upgrading it from older versions of the game.
pub fn parse(json: &str) -> Result<SaveGame, String> {
    let raw: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("not a save file ({e})"))?;
    serde_json::from_value(upgrade(raw)?).map_err(|e| format!("damaged save file ({e})"))
}

/// Build a game (the simulation alone) from a save file's JSON.
pub fn load_json(json: &str) -> Result<App, String> {
    load(&parse(json)?)
}

/// [`load_json`], into an app `build` makes from the save's config (e.g. the whole game, with
/// drawing and controls: `vs_game::save::load_json`).
pub fn load_json_with(json: &str, build: impl FnOnce(&GameConfig) -> App) -> Result<App, String> {
    load_with(&parse(json)?, build)
}

/// Build a game (the simulation alone) from a save already in the current format (see [`parse`]).
pub fn load(save: &SaveGame) -> Result<App, String> {
    load_with(save, crate::build_app_with)
}

/// [`load`], into an app `build` makes from the save's config.
pub fn load_with(save: &SaveGame, build: impl FnOnce(&GameConfig) -> App) -> Result<App, String> {
    if save.version != VERSION {
        return Err(format!("save is version {}, expected {VERSION} (use save::parse to upgrade it)", save.version));
    }
    let mut app = build(&config_of(save)?);
    let world = &mut app.world;

    // Start from an empty roster: the fresh game's starting workers go.
    let fresh: Vec<Entity> = {
        let mut q = world.query_filtered::<Entity, Or<(With<Worker>, With<Soldier>, With<Enemy>, With<Building>)>>();
        q.iter(world).collect()
    };
    for e in fresh {
        world.despawn(e);
    }

    {
        let mut vw = world.resource_mut::<VoxelWorld>();
        for &(p, b) in &save.blocks {
            vw.set(iv(p), BlockId(b));
        }
    }
    world.resource_mut::<Time>().tick = save.tick;
    world.insert_resource(save.offers.clone());
    world.insert_resource(Rng::from_state(save.rng));
    world.resource_mut::<NetIds>().resume_after(save.last_net_id);
    {
        let mut waves = world.resource_mut::<PerPlayer<Waves>>();
        waves[PlayerId(0)] = Waves { wave: save.wave, phase: save.phase };
    }
    // Player 0's share is at the top level of the file (as in single-player saves).
    let first = SavedPlayer {
        keep_level: save.keep_level,
        keep_upgrading: save.keep_upgrading,
        keep_max_hp: save.keep_max_hp,
        keep_hp: save.keep_hp,
        stock: save.stock.clone(),
        produced: save.produced.clone(),
        stats: save.stats.clone(),
        recall: save.recall,
        orders: save.orders.clone(),
        last_order_id: save.last_order_id,
        jobs: Vec::new(),
        keep_store: save.keep_store.clone(),
        turret_upgrades: save.turret_upgrades,
        waves: None,
        muster: save.muster,
    };
    let players = crate::players::count(world);
    for (i, s) in std::iter::once(&first).chain(&save.other_players).enumerate().take(players) {
        load_player(world, PlayerId(i as u8), s);
    }
    // (Player 0's jobs: kept apart above so the list isn't copied.)
    load_jobs(world, PlayerId(0), &save.jobs);

    world.insert_resource(save.camps.clone());
    let book = world.resource::<crate::rules::RuleBook>().clone();
    // A saved unit's kind: by its id, else the game's own kind `own`.
    let kind_of = |u: &SavedUnit, own: u16| u.kind.as_deref().and_then(|id| book.find(id)).unwrap_or(crate::rules::Kind(own));
    for u in &save.workers {
        let pos = v3(u.pos);
        let mut w = Worker::new();
        w.carrying = u.carrying.map(|(r, n)| (ResourceId(r as _), n));
        w.sheltered = u.sheltered;
        w.kind = kind_of(u, book.ids.worker);
        let (max, half) = (book.kind(w.kind).health, book.kind(w.kind).half);
        let mut health = Health::new(max);
        health.hp = u.hp.min(max);
        world.spawn((w, NetId(u.id), Owner(PlayerId(u.owner)), Friendly, Selectable, CharacterBody::new(pos, half), Position(pos), health));
    }
    for u in &save.soldiers {
        let kind = kind_of(u, if u.archer { book.ids.archer } else { book.ids.soldier });
        crate::military::spawn_fighter(world, PlayerId(u.owner), NetId(u.id), v3(u.pos), u.hp, kind);
        if let Some(post) = u.guard {
            let mut q = world.query::<(&NetId, &mut Soldier)>();
            if let Some((_, mut s)) = q.iter_mut(world).find(|(id, _)| id.0 == u.id) {
                s.guard = Some(v3(post));
            }
        }
    }
    for c in &save.charges {
        crate::dynamite::spawn_charge(world, PlayerId(c.owner), NetId(c.id), crate::dynamite::Charge { at: IVec3::from_array(c.at), fuse: c.fuse, armed: c.armed });
    }
    for u in &save.enemies {
        let kind = kind_of(u, if u.brute { book.ids.brute } else if u.archer { book.ids.enemy_archer } else { book.ids.enemy });
        let looks = if u.kind.is_some() { crate::enemy::enemy_looks(&book, kind) } else { (u.archer, u.brute) };
        let health = Health { hp: u.hp, max: u.max_hp };
        if book.kind(kind).side == crate::rules::Side::Neutral {
            // A neutral: no wave of its own; a camp's guard keeps its post.
            let mut e = world.spawn(crate::enemy::enemy_body(NetId(u.id), v3(u.pos), health, looks, kind, book.kind(kind).half));
            if let (Some(camp), Some(post)) = (u.camp, u.guard) {
                let rule = save.camps.list.get(camp as usize).and_then(|c| book.neutrals.camps.get(c.rule as usize));
                let (alert, leash) = rule.map_or((12.0, 24.0), |r| (r.alert, r.leash));
                e.insert(crate::neutrals::Guard { camp, post: v3(post), alert, leash });
            }
        } else {
            world.spawn(crate::enemy::enemy_bundle(NetId(u.id), v3(u.pos), health, looks, kind, book.kind(kind).half, PlayerId(u.owner)));
        }
    }
    for s in &save.buildings {
        let b = Building {
            kind: s.kind,
            origin: iv(s.origin),
            blocks: s.blocks.iter().map(|&(p, blk)| (iv(p), BlockId(blk))).collect(),
            complete: s.complete,
            supplied: s.supplied,
            upgraded: s.upgraded,
            upgrading: s.upgrading,
            guns: s.guns.iter().map(|g| NetId(*g)).collect(),
            size: s.size.unwrap_or([0, 0]),
            structure: s.structure.as_deref().and_then(|id| book.find_structure(id)),
        };
        let e = world.spawn((b.clone(), NetId(s.id), Position(b.center()), Owner(PlayerId(s.owner)))).id();
        if s.ruined {
            world.entity_mut(e).insert(crate::turrets::Ruin);
        }
        if let Some(d) = &s.demolishing {
            world.entity_mut(e).insert(d.clone());
        }
        if b.complete {
            let mut queue = bevy_ecs::world::CommandQueue::default();
            let book = world.resource::<crate::rules::RuleBook>().clone();
            crate::buildings::activate(&mut Commands::new(&mut queue, world), e, &b, PlayerId(s.owner), &book);
            queue.apply(world);
        }
        if let (Some((growth, harvest_posted)), Some(mut farm)) = (s.farm, world.get_mut::<Farm>(e)) {
            farm.growth = growth;
            farm.harvest_posted = harvest_posted;
        }
        if let (Some(items), Some(mut store)) = (&s.store, world.get_mut::<Store>(e)) {
            store.items = items_stock(items);
        }
        if let (Some(saved), Some(mut forge)) = (&s.forge, world.get_mut::<crate::forge::Forge>(e)) {
            *forge = saved.clone();
        }
        if let Some(route) = &s.route {
            world.entity_mut(e).insert(route.clone());
        }
    }
    for d in &save.demands {
        world.spawn((
            crate::storage::Demand {
                site: iv(d.site),
                radius: d.radius,
                needs: items_stock(&d.needs),
                total: items_stock(&d.total),
                action: d.action,
                group: d.group,
            },
            NetId(d.id),
            Owner(PlayerId(d.owner)),
        ));
    }
    for c in &save.carts {
        let cargo = c.cargo.map(|(r, n)| (ResourceId(r as _), n));
        match &c.trader {
            Some(t) => crate::markets::spawn_trader(world, PlayerId(c.owner), NetId(c.id), v3(c.pos), cargo, t.clone()),
            None => crate::transport::spawn_cart(world, PlayerId(c.owner), NetId(c.id), v3(c.pos), cargo),
        }
    }
    world.resource_mut::<crate::water::WaterSim>().active = save.water.iter().map(|&[x, y, z]| (x, y, z)).collect();
    world.insert_resource(save.market.clone());
    for b in &save.boats {
        crate::transport::spawn_boat(world, PlayerId(b.owner), NetId(b.id), vs_core::glam::Vec2::new(b.pos[0], b.pos[2]), items_stock(&b.cargo));
    }
    Ok(app)
}
