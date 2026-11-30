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
use crate::workers::{Jobs, WORKER_HALF, WORKER_HP, WorkJob, Worker, WorkerOrders};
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
    &[((0, 1, 0), migrate_to_0_1_0), ((0, 2, 0), migrate_to_0_2_0), ((0, 3, 0), migrate_to_0_3_0), ((0, 4, 0), migrate_to_0_4_0), ((0, 5, 0), migrate_to_0_5_0), ((0, 6, 0), migrate_to_0_6_0)];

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
}

#[derive(Serialize, Deserialize)]
struct SavedCart {
    id: u32,
    pos: F3,
    cargo: Option<(u8, u32)>,
    /// A trade cart's post and market (0.6.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trader: Option<crate::markets::Trader>,
}

#[derive(Serialize, Deserialize)]
struct SavedBoat {
    id: u32,
    pos: F3,
    cargo: Vec<u32>,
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
}

#[derive(Serialize, Deserialize)]
struct SavedJob {
    group: u32,
    work: SavedWork,
    site: F3,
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
    /// Enemies: an archer (ranged).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    archer: bool,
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
    let (stock, produced) = p0::<Stockpile>(world).amounts();
    let waves = world.resource::<Waves>();
    let orders = p0::<Orders>(world);
    let jobs = p0::<Jobs>(world).board.iter().map(|(_, j)| SavedJob {
        group: j.group,
        work: match j.data {
            WorkJob::Dig(p) => SavedWork::Dig(p3(p)),
            WorkJob::Chop(i) => SavedWork::Chop(i),
            WorkJob::Build(p, b) => SavedWork::Build(p3(p), b.0),
            WorkJob::Construct(p, b) => SavedWork::Construct(p3(p), b.0),
            WorkJob::Harvest(p) => SavedWork::Harvest(p3(p)),
            WorkJob::Supply(d, r, n) => SavedWork::Supply(d.0, r.0, n),
            WorkJob::Smith(p) => SavedWork::Smith(p3(p)),
        },
        site: f3(j.site),
    });
    let mut save = SaveGame {
        version: VERSION.into(),
        map,
        enemy_settings: enemies,
        creative: world.resource::<GameConfig>().creative,
        world: world.resource::<GameConfig>().world,
        keep_level: p0::<Keep>(world).level,
        keep_upgrading: p0::<Keep>(world).upgrading,
        keep_max_hp: p0::<Keep>(world).max_hp,
        tick: world.resource::<Time>().tick,
        rng: world.resource::<Rng>().state(),
        last_net_id: world.resource::<NetIds>().last(),
        stock,
        produced,
        keep_hp: p0::<Keep>(world).hp,
        wave: waves.wave,
        phase: waves.phase,
        stats: p0::<GameStats>(world).clone(),
        recall: p0::<WorkerOrders>(world).recall,
        orders: orders.list.clone(),
        last_order_id: orders.last_id(),
        jobs: jobs.collect(),
        blocks: world.resource::<VoxelWorld>().changes().map(|(p, b)| (p3(p), b.0)).collect(),
        workers: Vec::new(),
        soldiers: Vec::new(),
        enemies: Vec::new(),
        buildings: Vec::new(),
        keep_store: Vec::new(),
        demands: Vec::new(),
        carts: Vec::new(),
        boats: Vec::new(),
        water: world.resource::<crate::water::WaterSim>().active.iter().map(|&(x, y, z)| [x, y, z]).collect(),
        market: world.resource::<crate::trade::Market>().clone(),
        turret_upgrades: *p0::<crate::workshop::TurretUpgrades>(world),
    };
    let unit = |id: &NetId, body: &CharacterBody, h: &Health| SavedUnit {
        id: id.0,
        pos: f3(body.position),
        hp: h.hp,
        max_hp: h.max,
        carrying: None,
        sheltered: false,
        guard: None,
        archer: false,
    };
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Worker)>();
    for (id, body, h, w) in q.iter(world) {
        save.workers.push(SavedUnit { carrying: w.carrying.map(|(r, n)| (r.0, n)), sheltered: w.sheltered, ..unit(id, body, h) });
    }
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Soldier)>();
    save.soldiers = q.iter(world).map(|(id, body, h, s)| SavedUnit { guard: s.guard.map(f3), ..unit(id, body, h) }).collect();
    let mut q = world.query::<(&NetId, &CharacterBody, &Health, &Enemy)>();
    save.enemies = q.iter(world).map(|(id, body, h, e)| SavedUnit { archer: e.ranged, ..unit(id, body, h) }).collect();
    let mut q = world.query::<(&NetId, &Building, Option<&Farm>, Option<&Store>, Has<crate::turrets::Ruin>, Option<&crate::forge::Forge>)>();
    save.buildings = q
        .iter(world)
        .map(|(id, b, farm, store, ruined, forge)| SavedBuilding {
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
        })
        .collect();
    // Query order is storage order; sort so equal games give equal files.
    for list in [&mut save.workers, &mut save.soldiers, &mut save.enemies] {
        list.sort_by_key(|u| u.id);
    }
    save.buildings.sort_by_key(|b| b.id);
    let mut q = world.query_filtered::<&Store, With<crate::keep::KeepBuilding>>();
    save.keep_store = q.iter(world).next().map(store_items).unwrap_or_default();
    let mut q = world.query::<(&NetId, &crate::storage::Demand)>();
    save.demands = q
        .iter(world)
        .map(|(id, d)| SavedDemand {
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
    let mut q = world.query::<(&NetId, &CharacterBody, &crate::transport::Cart, Option<&crate::markets::Trader>)>();
    save.carts = q.iter(world).map(|(id, b, c, t)| SavedCart { id: id.0, pos: f3(b.position), cargo: c.cargo.map(|(r, n)| (r.0, n)), trader: t.cloned() }).collect();
    save.carts.sort_by_key(|c| c.id);
    let mut q = world.query::<(&NetId, &Position, &crate::transport::Boat)>();
    save.boats = q.iter(world).map(|(id, p, b)| SavedBoat { id: id.0, pos: f3(p.0), cargo: stock_items(&b.cargo) }).collect();
    save.boats.sort_by_key(|b| b.id);
    save
}

pub fn to_json(world: &mut World) -> String {
    serde_json::to_string(&save(world)).unwrap_or_default()
}

/// The map a save file was played on, without loading it.
pub fn config_of(save: &SaveGame) -> Result<GameConfig, String> {
    let map = match &save.map {
        SavedMap::RiverValley => MapChoice::RiverValley,
        SavedMap::Painted(d) => MapChoice::Painted(crate::maps::painted_from_digits(d).ok_or("damaged map in save file")?),
    };
    Ok(GameConfig { map, enemies: save.enemy_settings.sanitized(), world: save.world.sanitized(), players: 1, creative: save.creative })
}

/// Read a save file's JSON, upgrading it from older versions of the game.
pub fn parse(json: &str) -> Result<SaveGame, String> {
    let raw: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("not a save file ({e})"))?;
    serde_json::from_value(upgrade(raw)?).map_err(|e| format!("damaged save file ({e})"))
}

/// Build a game from a save file's JSON.
pub fn load_json(json: &str) -> Result<App, String> {
    load(&parse(json)?)
}

/// Build a game from a save already in the current format (see [`parse`]).
pub fn load(save: &SaveGame) -> Result<App, String> {
    if save.version != VERSION {
        return Err(format!("save is version {}, expected {VERSION} (use save::parse to upgrade it)", save.version));
    }
    let mut app = crate::build_app_with(&config_of(save)?);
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
    world.insert_resource(Rng::from_state(save.rng));
    world.resource_mut::<NetIds>().resume_after(save.last_net_id);
    *p0_mut::<Stockpile>(world) = Stockpile::restore(&save.stock, &save.produced);
    {
        let mut keep = p0_mut::<Keep>(world);
        keep.hp = save.keep_hp;
        keep.max_hp = save.keep_max_hp.max(1.0);
        keep.level = save.keep_level.clamp(1, crate::keep::MAX_LEVEL);
        keep.upgrading = save.keep_upgrading;
    }
    {
        let mut waves = world.resource_mut::<Waves>();
        waves.wave = save.wave;
        waves.phase = save.phase;
    }
    *p0_mut::<GameStats>(world) = save.stats.clone();
    p0_mut::<WorkerOrders>(world).recall = save.recall;
    *p0_mut::<Orders>(world) = Orders::restore(save.orders.clone(), save.last_order_id);

    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[PlayerId(0)];
        let forest = world.resource::<Forest>();
        let mut board = JobBoard::default();
        for j in &save.jobs {
            let work = match j.work {
                SavedWork::Dig(p) => WorkJob::Dig(iv(p)),
                SavedWork::Chop(i) if i < forest.trees.len() => WorkJob::Chop(i),
                SavedWork::Chop(_) => continue,
                SavedWork::Build(p, b) => WorkJob::Build(iv(p), BlockId(b)),
                SavedWork::Construct(p, b) => WorkJob::Construct(iv(p), BlockId(b)),
                SavedWork::Harvest(p) => WorkJob::Harvest(iv(p)),
                SavedWork::Supply(d, r, n) => WorkJob::Supply(NetId(d), ResourceId(r as _), n),
                SavedWork::Smith(p) => WorkJob::Smith(iv(p)),
            };
            board.post_in(j.group, work, v3(j.site));
        }
        jobs.board = board;
        jobs.rebuild_reserved(forest);
    });

    for u in &save.workers {
        let pos = v3(u.pos);
        let mut w = Worker::new();
        w.carrying = u.carrying.map(|(r, n)| (ResourceId(r as _), n));
        w.sheltered = u.sheltered;
        let mut health = Health::new(WORKER_HP);
        health.hp = u.hp.min(WORKER_HP);
        world.spawn((w, NetId(u.id), Owner(PlayerId(0)), Friendly, Selectable, CharacterBody::new(pos, WORKER_HALF), Position(pos), health));
    }
    for u in &save.soldiers {
        crate::military::spawn_soldier(world, PlayerId(0), NetId(u.id), v3(u.pos), u.hp);
        if let Some(post) = u.guard {
            let mut q = world.query::<(&NetId, &mut Soldier)>();
            if let Some((_, mut s)) = q.iter_mut(world).find(|(id, _)| id.0 == u.id) {
                s.guard = Some(v3(post));
            }
        }
    }
    for u in &save.enemies {
        world.spawn(crate::enemy::enemy_bundle(NetId(u.id), v3(u.pos), Health { hp: u.hp, max: u.max_hp }, u.archer));
    }
    for s in &save.buildings {
        let b = Building {
            kind: s.kind,
            origin: iv(s.origin),
            blocks: s.blocks.iter().map(|&(p, blk)| (iv(p), BlockId(blk))).collect(),
            complete: s.complete,
            supplied: s.supplied,
        };
        let e = world.spawn((b.clone(), NetId(s.id), Position(b.center()), Owner(PlayerId(0)))).id();
        if s.ruined {
            world.entity_mut(e).insert(crate::turrets::Ruin);
        }
        if b.complete {
            let mut queue = bevy_ecs::world::CommandQueue::default();
            crate::buildings::activate(&mut Commands::new(&mut queue, world), e, &b);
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
    }
    {
        let mut q = world.query_filtered::<&mut Store, With<crate::keep::KeepBuilding>>();
        if let Some(mut cellar) = q.iter_mut(world).next() {
            cellar.items = items_stock(&save.keep_store);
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
            Owner(PlayerId(0)),
        ));
    }
    for c in &save.carts {
        let cargo = c.cargo.map(|(r, n)| (ResourceId(r as _), n));
        match &c.trader {
            Some(t) => crate::markets::spawn_trader(world, PlayerId(0), NetId(c.id), v3(c.pos), cargo, t.clone()),
            None => crate::transport::spawn_cart(world, PlayerId(0), NetId(c.id), v3(c.pos), cargo),
        }
    }
    world.resource_mut::<crate::water::WaterSim>().active = save.water.iter().map(|&[x, y, z]| (x, y, z)).collect();
    world.insert_resource(save.market.clone());
    *p0_mut::<crate::workshop::TurretUpgrades>(world) = save.turret_upgrades;
    for b in &save.boats {
        crate::transport::spawn_boat(world, PlayerId(0), NetId(b.id), vs_core::glam::Vec2::new(b.pos[0], b.pos[2]), items_stock(&b.cargo));
    }
    Ok(app)
}

/// Player 0's share of per-player state (saves hold a single player's game for now).
fn p0<T: Send + Sync + 'static>(world: &World) -> &T {
    &world.resource::<PerPlayer<T>>()[PlayerId(0)]
}

fn p0_mut<T: Send + Sync + 'static>(world: &mut World) -> Mut<'_, T> {
    world.resource_mut::<PerPlayer<T>>().map_unchanged(|p| &mut p[PlayerId(0)])
}
