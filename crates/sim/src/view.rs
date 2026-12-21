//! The game's state as typed records for any client (`docs/protocol-plan.md` §4): units,
//! buildings, vehicles and charges, the player's own state and job panel, and what happened.
//! No ECS components on the wire: these say what a client needs to show the game, in the
//! protocol's terms (tiles, heights, named resources, `NetId`s), and stay put while the
//! simulation's components change.
//!
//! [`full`] is everything as it is now, for a player starting to watch; a [`Viewer`] then gives
//! each player what changed since the last call ([`Viewer::update`]): records spawned, changed
//! (whole records) and gone, their player state and job panel when they changed, and events.
//! Updates are per player (today only the player state and job panel differ; with fog of war
//! the entities will too).
//!
//! Positions are rounded to hundredths of a block and health to tenths, so a record changes
//! when something a client could show does.

use std::collections::BTreeMap;

use bevy_ecs::prelude::*;
use vs_core::hash::FastHashMap;
use vs_core::{NetId, Position, Time};
use vs_economy::{ResourceId, Stock};

use crate::actions::{Rect, Resource};
use crate::buildings::BuildingKind;
use crate::effects::FxEvent;
use crate::players::{Owner, PerPlayer, PlayerId};

/// A position: `[x, y, z]` in blocks, `y` the height (the feet, for a unit).
pub type Pos = [f32; 3];
/// An amount of a resource.
pub type Amount = (Resource, u32);

/// Something on the map with an id.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Thing {
    Unit(Unit),
    Building(Building),
    Vehicle(Vehicle),
    Charge(Charge),
}

impl Thing {
    pub fn id(&self) -> u32 {
        match self {
            Thing::Unit(u) => u.id,
            Thing::Building(b) => b.id,
            Thing::Vehicle(v) => v.id,
            Thing::Charge(c) => c.id,
        }
    }
}

/// A worker, soldier or enemy.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Unit {
    pub id: u32,
    /// Its kind's id in the game's rules ("worker", "soldier", "archer", "enemy",
    /// "enemy_archer", "brute", or a kind of the rules' own: see `LobbyView`'s rules).
    pub kind: String,
    /// The player it belongs to (`None`: an enemy).
    pub owner: Option<u8>,
    pub pos: Pos,
    pub hp: f32,
    pub max_hp: f32,
    pub state: UnitState,
    /// What a worker is carrying.
    pub carrying: Option<Amount>,
    /// What's slowing or hurting it.
    #[serde(default)]
    pub effects: Vec<UnitEffect>,
    /// A soldier told to hold a spot: where.
    #[serde(default)]
    pub guard: Option<Pos>,
}

/// Something a hit left on a unit for a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum UnitEffect {
    Slowed,
    Poisoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum UnitState {
    Idle,
    Moving,
    /// At work on a job of this kind (or on its way to it).
    Working(JobKind),
    /// Getting material for a job from a store.
    Fetching,
    /// Taking goods to a store.
    Carrying,
    Fighting,
    /// Inside the keep (or a town center): hidden and safe.
    Sheltered,
}

/// What a worker's job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum JobKind {
    Dig,
    Chop,
    /// Placing a block of a wall, stairs, a bridge, … (fetching it first).
    Build,
    /// Placing a block of a paid-for building.
    Construct,
    Harvest,
    /// Carrying goods to where they're wanted.
    Supply,
    Smith,
    /// Taking goods to a builder working far from the stores.
    Bring,
}

/// A building (the keep is in [`Player`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Building {
    pub id: u32,
    pub kind: BuildingKind,
    /// Its structure kind's id in the game's rules ("house", or a kind of the rules' own built
    /// on `kind`).
    pub structure: String,
    pub owner: u8,
    /// The tiles it stands on.
    pub area: Rect,
    /// The height its floor is at.
    pub floor: i32,
    pub stage: Stage,
    /// Upgraded (houses, windmills, …).
    pub upgraded: bool,
    /// For buildings that need power: whether they get it.
    pub powered: Option<bool>,
    /// What it holds (stores, camps, docks, …).
    pub store: Vec<Amount>,
    /// Goods still to be brought before it can be built.
    pub demand: Vec<Amount>,
    /// A store: how much it holds (of each good; of its one good, if `single`).
    #[serde(default)]
    pub capacity: Option<u32>,
    #[serde(default)]
    pub single: bool,
    /// A store: room left, per good it takes.
    #[serde(default)]
    pub space: Vec<Amount>,
    /// Its blocks not in place yet (until it's done): `[x, y, z]` cells.
    #[serde(default)]
    pub plan: Vec<[i32; 3]>,
    /// A farm: how far its crops have grown, in percent.
    #[serde(default)]
    pub growth: Option<u8>,
    /// A turret: its head.
    #[serde(default)]
    pub turret: Option<TurretHead>,
    /// A fortress: its guns.
    #[serde(default)]
    pub guns: Vec<Gun>,
    /// A blacksmith: its smiths and what it's forging.
    #[serde(default)]
    pub smiths: Option<Smiths>,
    /// Where it ferries its goods to, if anywhere.
    #[serde(default)]
    pub route: Option<Ferry>,
    /// Its upgrade is under way.
    #[serde(default)]
    pub upgrading: bool,
}

/// A turret's head: where it looks and what it does.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TurretHead {
    /// The head's middle.
    pub pos: Pos,
    /// Where it aims: degrees anticlockwise from +x, seen from above (+z towards the viewer).
    pub aim: i16,
    /// It fires (has power, if it needs it).
    pub enabled: bool,
    pub range: f32,
    pub damage: f32,
    /// Seconds between shots.
    pub interval: f32,
    /// How much of its pillar is left, 0 to 1.
    pub health: f32,
}

/// One of a fortress's guns.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Gun {
    pub kind: crate::turrets::TurretKind,
    pub pos: Pos,
    /// As [`TurretHead::aim`].
    pub aim: i16,
}

/// A route: goods ferried from a store to another.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Ferry {
    /// The far end (a building's id).
    pub to: u32,
    /// Per good, how much to keep at the far end (as `SetRouteCap` sets it).
    pub caps: Vec<Amount>,
}

/// A blacksmith's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Smiths {
    pub assigned: u8,
    /// Bars its iron and wood on hand make.
    pub ore: u32,
    /// More iron and wood are on their way.
    pub ordered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Stage {
    /// Placed: goods are on their way.
    Blueprint,
    /// Going up: this many percent of its blocks are in place.
    Building(u8),
    Done,
    /// Knocked down by enemies; it can be rebuilt.
    Ruin,
    /// Being taken down by its workers.
    Demolishing,
}

/// A cart, a boat or a trade cart.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Vehicle {
    pub id: u32,
    pub kind: VehicleKind,
    pub owner: Option<u8>,
    pub pos: Pos,
    pub cargo: Vec<Amount>,
    /// Which way it faces, as [`TurretHead::aim`] (`None`: standing, no way in particular).
    #[serde(default)]
    pub heading: Option<i16>,
    /// A trade cart: its trading post's id, and which neutral market it trades with.
    #[serde(default)]
    pub post: Option<u32>,
    #[serde(default)]
    pub market: Option<u8>,
    /// A trade cart that finds no road (a river in the way).
    #[serde(default)]
    pub blocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum VehicleKind {
    Cart,
    Boat,
    /// Trades between a trading post and a market.
    TradeCart,
}

/// A dynamite charge.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Charge {
    pub id: u32,
    pub owner: u8,
    /// The tile, `[x, z]`, and the height of the cell it sits in.
    pub at: [i32; 2],
    pub height: i32,
    /// Its goods have been brought: it can be set off.
    pub armed: bool,
    /// The fuse is burning.
    pub lit: bool,
    /// Seconds of fuse left, while it burns.
    #[serde(default)]
    pub fuse: Option<f32>,
}

/// A player's own state: what their HUD shows.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Player {
    pub player: u8,
    pub stock: Vec<Amount>,
    pub population: Population,
    pub keep: Keep,
    pub wave: Wave,
    /// Turret upgrade levels bought.
    pub research: Research,
    /// Open trade offers to or from this player.
    pub offers: Vec<Offer>,
    /// The match is over for this player (their keep fell, or the match was decided).
    pub over: bool,
    pub won: bool,
    /// Their power grid.
    #[serde(default)]
    pub power: Power,
    /// Workers no job has (they help the highest job on the list with work).
    #[serde(default)]
    pub free_workers: u32,
    /// Their workers are told to shelter in the keep.
    #[serde(default)]
    pub recall: bool,
    /// What the merchants at a trading post trade today.
    #[serde(default)]
    pub trades: Vec<Trade>,
    /// How their game has gone.
    #[serde(default)]
    pub stats: Stats,
}

/// What merchants trade for gold, today (prices move with each trade).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Trade {
    pub good: Resource,
    /// How much of it they want for `gold`.
    pub sell: u32,
    /// How much of it they give for `gold`.
    pub buy: u32,
    pub gold: u32,
}

/// A player's game so far.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Stats {
    pub seconds: u32,
    pub enemies_killed: u32,
    pub workers_trained: u32,
    pub workers_lost: u32,
    pub soldiers_recruited: u32,
    pub soldiers_lost: u32,
    pub buildings_built: u32,
    /// Everything gathered, all game.
    pub gathered: Vec<Amount>,
}

/// What everyone in the match knows of a player (the players panel, keeps' colours).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlayerSummary {
    pub player: u8,
    pub name: String,
    /// Their keep: its tiles, floor, height and hit points.
    pub keep: Rect,
    pub floor: i32,
    pub height: i32,
    pub hp: f32,
    pub max_hp: f32,
    /// Out of the game (their keep fell, or they lost).
    pub fallen: bool,
    /// Not connected.
    pub away: bool,
    /// Last keep standing in teams: their team (`None`: no teams).
    pub team: Option<u8>,
    pub workers: u32,
    pub soldiers: u32,
    pub wave: u32,
    /// Their keep's level (their buildings show more detail as it rises).
    #[serde(default)]
    pub level: u8,
}

/// A job on a player's board, where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct JobSite {
    pub id: u32,
    pub kind: JobKind,
    /// The order (job panel line) it belongs to.
    pub order: u32,
    /// The cell worked on (a tree: the top of its trunk, its crown's radius as `reach`; a farm:
    /// its corner).
    pub at: [i32; 3],
    #[serde(default)]
    pub reach: i32,
}


/// A player's power grid: what their producers supply and their consumers ask for (whole
/// units), and whether some ask goes unmet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Power {
    pub supply: u32,
    pub demand: u32,
    pub short: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Population {
    /// Workers and soldiers there are.
    pub units: u32,
    /// Being trained or recruited (their goods are on the way).
    pub queued: u32,
    /// Room for this many.
    pub cap: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Keep {
    /// Its id. (Actions at the keep, like training, need none: they take the keep when no id
    /// is given.)
    pub id: Option<u32>,
    pub area: Rect,
    pub floor: i32,
    pub level: u8,
    pub hp: f32,
    pub max_hp: f32,
    /// Seconds left on an upgrade under way.
    pub upgrading: Option<u32>,
    pub fallen: bool,
    /// Its cellar: what it holds, how much of each good fits, and room left per good.
    #[serde(default)]
    pub store: Vec<Amount>,
    #[serde(default)]
    pub capacity: u32,
    #[serde(default)]
    pub space: Vec<Amount>,
    /// Where fighters trained here go and stand guard (`None`: by the keep).
    #[serde(default)]
    pub muster: Option<[i32; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Wave {
    /// The last wave that came (0: none yet).
    pub number: u32,
    pub phase: WavePhase,
    /// Seconds until the next wave comes (between waves).
    pub seconds_left: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum WavePhase {
    /// Time to build before the next wave.
    Waiting,
    /// Enemies are arriving.
    Arriving,
    Fighting,
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Research {
    pub damage: u8,
    pub range: u8,
    pub fire_rate: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Offer {
    pub id: u32,
    pub from: u8,
    pub to: u8,
    pub give: Amount,
    pub want: Amount,
    /// Seconds before it lapses.
    #[serde(default)]
    pub seconds_left: u32,
}

/// One line of the job panel.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Order {
    pub order: u32,
    pub label: String,
    /// Its place in the list (0: first, done before the rest).
    pub priority: u32,
    /// Workers kept on it.
    pub workers: u32,
    /// At most this many workers at once (`None`: no limit).
    pub max: Option<u32>,
    /// Jobs done of the `total` it started with.
    pub done: u32,
    pub total: u32,
    /// A standing order (it stays when it has no jobs, and can't be cancelled).
    pub permanent: bool,
    /// Jobs of it being worked on now.
    #[serde(default)]
    pub busy: u32,
    /// Where its work is (the middle of its jobs left, to the block), if it has any.
    #[serde(default)]
    pub focus: Option<Pos>,
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Event {
    /// An arrow or bolt flew (it has already hit).
    Arrow { from: Pos, to: Pos },
    /// A puff of smoke: a unit appeared or vanished, a block broke. `color`: RGBA, 0-255.
    Poof {
        at: Pos,
        #[serde(default)]
        color: [u8; 4],
    },
    /// A player's next wave started coming.
    WaveStarted { player: u8, wave: u32 },
    /// A building was finished.
    Built { id: u32 },
    /// A building was knocked down or taken away.
    Destroyed { id: u32 },
    /// The match is over for a player.
    GameOver { player: u8, won: bool },
}

/// What a player is told about the game: everything (`full`: the first update), or what
/// changed since the last one.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct State {
    /// The simulation tick it shows.
    pub tick: u64,
    /// Lists every thing there is: forget any not listed.
    pub full: bool,
    /// New things.
    pub spawned: Vec<Thing>,
    /// Things that changed, each in full (units that only moved come in `moved` instead).
    pub changed: Vec<Thing>,
    /// Units that only moved since last told, packed (see [`Moves`]). A unit not listed walks
    /// on by the step it was last listed with (see [`Steps`]).
    #[serde(default)]
    pub moved: Moves,
    /// Things that are gone (by id).
    pub gone: Vec<u32>,
    /// Things that went out of sight (by id): still there as far as anyone knows (keep a
    /// ghost of a building where it was last seen). They come back as `spawned`.
    #[serde(default)]
    pub hidden: Vec<u32>,
    /// The player's whole view of the map (`full` updates, and any with too many changes to list).
    #[serde(default)]
    pub sight: Option<SightMap>,
    /// Tiles whose sight changed (other updates).
    #[serde(default)]
    pub sight_changes: SightChanges,
    /// The player's own state, when it changed.
    pub player: Option<Player>,
    /// The job panel, when it changed.
    pub orders: Option<Vec<Order>>,
    pub events: Vec<Event>,
    /// Every player in the match, as everyone knows them (when that changed).
    #[serde(default)]
    pub players: Option<Vec<PlayerSummary>>,
    /// Jobs put on the player's board (all of them in a full state), and jobs gone from it.
    #[serde(default)]
    pub jobs: Vec<JobSite>,
    #[serde(default)]
    pub jobs_done: Vec<u32>,
    /// Every shot in flight that the player sees, when that changed (`[]`: none any more).
    #[serde(default)]
    pub shots: Option<Vec<Shot>>,
}

impl State {
    /// Nothing to tell.
    pub fn is_empty(&self) -> bool {
        self.spawned.is_empty()
            && self.changed.is_empty()
            && self.moved.is_empty()
            && self.gone.is_empty()
            && self.hidden.is_empty()
            && self.sight.is_none()
            && self.sight_changes.is_empty()
            && self.player.is_none()
            && self.orders.is_none()
            && self.events.is_empty()
            && self.players.is_none()
            && self.jobs.is_empty()
            && self.jobs_done.is_empty()
            && self.shots.is_none()
    }
}

/// What a player sees of a tile (fog of war).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Sight {
    /// Never seen.
    Unseen,
    /// Seen before: as it was then.
    Explored,
    /// In sight now.
    Visible,
}

impl Sight {
    fn of(s: u8) -> Self {
        match s {
            crate::vision::VISIBLE => Sight::Visible,
            crate::vision::EXPLORED => Sight::Explored,
            _ => Sight::Unseen,
        }
    }

    /// As `vision` numbers it.
    pub fn state(self) -> u8 {
        match self {
            Sight::Unseen => crate::vision::UNSEEN,
            Sight::Explored => crate::vision::EXPLORED,
            Sight::Visible => crate::vision::VISIBLE,
        }
    }
}

/// A player's whole view: runs of `[sight, count]` (0 unseen, 1 explored, 2 visible) over the
/// map's tiles row by row from its north-west corner (`origin`), `width` to a row.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SightMap {
    pub origin: [i32; 2],
    pub width: u32,
    pub depth: u32,
    pub runs: Vec<[u32; 2]>,
}

/// A shot in flight (an arrow, a bolt, a shell): where it is, and the radius it blasts when it
/// lands (0: it hits one target).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Shot {
    pub at: Pos,
    pub blast: f32,
}

/// Every shot in flight that player `p` sees.
fn shots(world: &mut World, p: PlayerId) -> Vec<Shot> {
    let mut q = world.query::<(&vs_combat::Projectile, &vs_core::Position)>();
    let vision = world.resource::<crate::vision::Vision>();
    let mut out: Vec<Shot> = q.iter(world).filter(|(_, at)| vision.sees(p, [at.0.x.floor() as i32, at.0.z.floor() as i32])).map(|(s, at)| Shot { at: pos(at.0), blast: round(s.aoe_radius, 100.0) }).collect();
    out.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// A colour as 0-255 RGBA.
fn rgba(c: [f32; 4]) -> [u8; 4] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Units that only moved since last told, four numbers a unit, one after another: its id as
/// the step from the unit before it (the first from 0; ids come in order), then how far it moved
/// since the player was last told where it is, along x, y and z, in hundredths of a block.
/// `[51, 25, 0, -3, 2, 0, 0, 40]`: unit 51 moved 0.25 along x and -0.03 along z, unit 53 0.4
/// along z. (Most of a busy turn's records are units walking: these are a third the size of
/// `[id, [x, y, z]]` and compress far better.)
///
/// A unit that makes the same step again isn't listed: it walks on by its last step each update
/// until it's listed with another (`[0, 0, 0]` when it stops), comes in whole (`spawned` or
/// `changed`: it then stands until listed) or goes (`gone`, `hidden`). [`Steps`] keeps that.
/// (A third of the units walking in a busy game make the same step as the turn before.)
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Moves(pub Vec<i32>);

impl Moves {
    /// Unit `step` ids after the last one pushed (or after 0) moved by `by` (hundredths).
    fn push(&mut self, step: u32, by: [i32; 3]) {
        self.0.extend([step as i32, by[0], by[1], by[2]]);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Units listed.
    pub fn len(&self) -> usize {
        self.0.len() / 4
    }

    /// Each unit's id and how far it moved (hundredths of a block: see [`Thing::move_by`]).
    pub fn iter(&self) -> impl Iterator<Item = (u32, [i32; 3])> + '_ {
        let mut id = 0u32;
        self.0.as_chunks::<4>().0.iter().map(move |m| {
            id = id.wrapping_add(m[0] as u32);
            (id, [m[1], m[2], m[3]])
        })
    }
}

/// What a client keeps to follow [`Moves`]: each unit's last step, for those walking on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Steps(std::collections::BTreeMap<u32, [i32; 3]>);

impl Steps {
    /// Move `things` as update `s` says: call after its `spawned` and `changed` are in, before
    /// its `gone` and `hidden` are forgotten.
    pub fn apply(&mut self, s: &State, things: &mut std::collections::BTreeMap<u32, Thing>) {
        if s.full {
            self.0.clear();
        }
        for t in s.spawned.iter().chain(&s.changed) {
            self.0.remove(&t.id());
        }
        // Those not listed walk on (both in id order).
        let mut listed = s.moved.iter().map(|(id, _)| id).peekable();
        for (id, step) in &self.0 {
            while listed.next_if(|l| l < id).is_some() {}
            if listed.peek() != Some(id)
                && let Some(t) = things.get_mut(id)
            {
                t.move_by(*step);
            }
        }
        for (id, by) in s.moved.iter() {
            if let Some(t) = things.get_mut(&id) {
                t.move_by(by);
            }
            if by == [0; 3] {
                self.0.remove(&id);
            } else {
                self.0.insert(id, by);
            }
        }
        for id in s.gone.iter().chain(&s.hidden) {
            self.0.remove(id);
        }
    }
}

/// A coordinate in hundredths of a block (positions in records are whole hundredths).
fn hundredths(v: f32) -> i32 {
    (v * 100.0).round() as i32
}

/// Tiles whose sight changed, by what they are now: each list is the tiles' `x, z` one after
/// another (`[x, z, x, z, …]`), in z, then x order.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SightChanges {
    #[serde(default)]
    pub visible: Vec<i32>,
    #[serde(default)]
    pub explored: Vec<i32>,
    #[serde(default)]
    pub unseen: Vec<i32>,
}

impl SightChanges {
    fn of(changes: &[crate::vision::Change]) -> Self {
        let mut s = Self::default();
        for &(at, st) in changes {
            let list = match Sight::of(st) {
                Sight::Visible => &mut s.visible,
                Sight::Explored => &mut s.explored,
                Sight::Unseen => &mut s.unseen,
            };
            list.extend(at);
        }
        s
    }

    pub fn is_empty(&self) -> bool {
        self.visible.is_empty() && self.explored.is_empty() && self.unseen.is_empty()
    }

    /// Every tile listed, with what it is now.
    pub fn iter(&self) -> impl Iterator<Item = ([i32; 2], Sight)> + '_ {
        fn tiles(v: &[i32], s: Sight) -> impl Iterator<Item = ([i32; 2], Sight)> + '_ {
            v.as_chunks::<2>().0.iter().map(move |&c| (c, s))
        }
        tiles(&self.visible, Sight::Visible).chain(tiles(&self.explored, Sight::Explored)).chain(tiles(&self.unseen, Sight::Unseen))
    }
}

impl Thing {
    /// Move it to `pos` (a unit; other things don't move this way).
    pub fn move_to(&mut self, pos: Pos) {
        if let Thing::Unit(u) = self {
            u.pos = pos;
        }
    }

    /// Move it by `by`, in hundredths of a block (a unit: see [`State::moved`]). Exactly where
    /// the game has it, as positions are whole hundredths.
    pub fn move_by(&mut self, by: [i32; 3]) {
        if let Thing::Unit(u) = self {
            for (c, d) in u.pos.iter_mut().zip(by) {
                *c = (hundredths(*c) + d) as f32 / 100.0;
            }
        }
    }
}

fn round(v: f32, steps: f32) -> f32 {
    (v * steps).round() / steps
}

fn pos(p: vs_core::glam::Vec3) -> Pos {
    [round(p.x, 100.0), round(p.y, 100.0), round(p.z, 100.0)]
}

/// Room left in a store, per good.
fn space(s: &crate::storage::Store) -> Vec<Amount> {
    Resource::ALL.into_iter().map(|r| (r, s.space_for(r.id()))).filter(|(_, n)| *n > 0).collect()
}

fn amounts(s: &Stock) -> Vec<Amount> {
    Resource::ALL.into_iter().map(|r| (r, s.get(r.id()))).filter(|(_, n)| *n > 0).collect()
}

fn amount((r, n): (ResourceId, u32)) -> Option<Amount> {
    Resource::of(r).map(|r| (r, n))
}

/// A direction on the ground as degrees anticlockwise from +x (seen from above, +z towards the
/// viewer): `None` for no direction.
fn degrees(x: f32, z: f32) -> Option<i16> {
    (x * x + z * z > 1e-4).then(|| (vs_core::dmath::atan2(-z, x).to_degrees().round() as i16).rem_euclid(360))
}

fn job_kind(job: &crate::workers::WorkJob) -> JobKind {
    use crate::workers::WorkJob as W;
    match job {
        W::Dig(_) => JobKind::Dig,
        W::Chop(_) => JobKind::Chop,
        W::Build(..) => JobKind::Build,
        W::Construct(..) => JobKind::Construct,
        W::Harvest(_) => JobKind::Harvest,
        W::Supply(..) => JobKind::Supply,
        W::Smith(_) => JobKind::Smith,
        W::Bring(..) => JobKind::Bring,
    }
}

/// Every thing on the map as a record, by id.
fn things(world: &mut World) -> Things {
    use crate::workers::Task;
    let mut out = Things::default();
    let hp = |h: Option<&vs_combat::Health>| h.map_or((0.0, 0.0), |h| (round(h.hp, 10.0), round(h.max, 10.0)));
    let moving = |b: Option<&vs_physics::CharacterBody>| b.is_some_and(|b| b.velocity.x * b.velocity.x + b.velocity.z * b.velocity.z > 0.01);
    // A unit's position is its feet (its `Position` is its body's middle).
    let feet = |p: &Position, b: Option<&vs_physics::CharacterBody>| pos(b.map_or(p.0, |b| b.position));

    let mut q = world.query::<(&NetId, &Position, &crate::workers::Worker, &Owner, Option<&vs_combat::Health>, Option<&vs_physics::CharacterBody>)>();
    let jobs = world.resource::<PerPlayer<crate::workers::Jobs>>();
    let ids: Vec<String> = world.resource::<crate::rules::RuleBook>().kinds.iter().map(|k| k.id.clone()).collect();
    let kind_id = |k: crate::rules::Kind| ids.get(k.0 as usize).cloned().unwrap_or_default();
    for (id, p, w, o, h, b) in q.iter(world) {
        let state = match w.task {
            _ if w.sheltered => UnitState::Sheltered,
            Task::Idle => UnitState::Idle,
            Task::Move | Task::Recall => UnitState::Moving,
            Task::Work(j) => jobs.0.get(o.0.index()).and_then(|b| b.board.get(j)).map_or(UnitState::Idle, |j| UnitState::Working(job_kind(&j.data))),
            Task::Fetch(_) => UnitState::Fetching,
            Task::Deliver => UnitState::Carrying,
        };
        let (hp, max_hp) = hp(h);
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind: kind_id(w.kind), owner: Some(o.0.0), pos: feet(p, b), hp, max_hp, state, carrying: w.carrying.and_then(amount), effects: Vec::new(), guard: None }));
    }
    let mut q = world.query::<(&NetId, &Position, &crate::military::Soldier, &Owner, Option<&vs_combat::Health>, Option<&vs_physics::CharacterBody>)>();
    for (id, p, s, o, h, b) in q.iter(world) {
        let state = if s.engaged {
            UnitState::Fighting
        } else if moving(b) {
            UnitState::Moving
        } else {
            UnitState::Idle
        };
        let (hp, max_hp) = hp(h);
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind: kind_id(s.kind), owner: Some(o.0.0), pos: feet(p, b), hp, max_hp, state, carrying: None, effects: Vec::new(), guard: s.guard.map(pos) }));
    }
    let mut q = world.query::<(&NetId, &Position, &crate::enemy::Enemy, Option<&vs_combat::Health>, Option<&vs_physics::CharacterBody>, Option<&vs_combat::Status>)>();
    for (id, p, e, h, b, s) in q.iter(world) {
        let kind = kind_id(e.kind);
        let (hp, max_hp) = hp(h);
        let state = if moving(b) {
            UnitState::Moving
        } else if e.striking() {
            UnitState::Fighting
        } else {
            UnitState::Idle
        };
        let mut effects = Vec::new();
        if s.is_some_and(|s| s.slowed()) {
            effects.push(UnitEffect::Slowed);
        }
        if s.is_some_and(|s| s.poisoned()) {
            effects.push(UnitEffect::Poisoned);
        }
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind, owner: None, pos: feet(p, b), hp, max_hp, state, carrying: None, effects, guard: None }));
    }

    // Goods still wanted by each blueprint (by its id).
    let mut wanted: BTreeMap<u32, Vec<Amount>> = BTreeMap::new();
    let mut q = world.query::<&crate::storage::Demand>();
    for d in q.iter(world) {
        if let crate::storage::DemandAction::Building(b) = d.action {
            wanted.insert(b, amounts(&d.needs));
        }
    }
    // Fortress guns, by id.
    let mut guns: BTreeMap<u32, Gun> = BTreeMap::new();
    let mut q = world.query::<(&NetId, &vs_combat::Turret, &crate::turrets::FortressGun, &Position)>();
    for (id, t, g, p) in q.iter(world) {
        guns.insert(id.0, Gun { kind: g.kind, pos: pos(p.0), aim: degrees(t.aim.x, t.aim.z).unwrap_or(0) });
    }
    let mut forges: BTreeMap<u32, Smiths> = BTreeMap::new();
    let mut q = world.query::<(&NetId, &crate::forge::Forge)>();
    for (id, f) in q.iter(world) {
        forges.insert(id.0, Smiths { assigned: f.assigned, ore: f.ore, ordered: f.ordered });
    }
    let mut routes: BTreeMap<u32, Ferry> = BTreeMap::new();
    let mut q = world.query::<(&NetId, &crate::routes::Route)>();
    for (id, r) in q.iter(world) {
        routes.insert(id.0, Ferry { to: r.to.0, caps: Resource::ALL.into_iter().map(|g| (g, r.cap(g.id()))).collect() });
    }
    let mut q = world.query::<(
        (&NetId, &crate::buildings::Building, &Owner, Has<crate::turrets::Ruin>, Has<crate::world_edits::Demolishing>, Option<&vs_power::Powered>, Option<&crate::storage::Store>),
        (Option<&crate::buildings::Farm>, Option<&vs_combat::Turret>, Option<&crate::turrets::TurretMount>, Option<&Position>),
    )>();
    let vw = world.resource::<vs_voxel::VoxelWorld>();
    let structures = world.resource::<crate::rules::RuleBook>();
    let (damage, registry, blocks) = (world.resource::<crate::enemy::BlockDamage>(), world.resource::<vs_voxel::BlockRegistry>(), world.resource::<crate::world::Blocks>());
    for ((id, b, o, ruin, demolishing, powered, store), (farm, turret, mount, head)) in q.iter(world) {
        let stage = if ruin {
            Stage::Ruin
        } else if demolishing {
            Stage::Demolishing
        } else if b.complete {
            Stage::Done
        } else if b.supplied {
            let placed = b.blocks.iter().filter(|(p, blk)| vw.get(*p) == *blk).count();
            Stage::Building((placed * 100 / b.blocks.len().max(1)).min(99) as u8)
        } else {
            Stage::Blueprint
        };
        let (lo, hi) = b.footprint();
        out.insert(
            id.0,
            Thing::Building(Building {
                id: id.0,
                kind: b.kind,
                structure: structures.stats(b.kind, b.structure).id.clone(),
                owner: o.0.0,
                area: Rect { min: lo.to_array(), max: hi.to_array() },
                floor: b.origin.y,
                stage,
                upgraded: b.upgraded,
                powered: powered.map(|p| p.0),
                store: store.map(|s| amounts(&s.items)).unwrap_or_default(),
                demand: wanted.get(&id.0).cloned().unwrap_or_default(),
                capacity: store.map(|s| s.capacity),
                single: store.is_some_and(|s| s.single),
                space: store.map(space).unwrap_or_default(),
                plan: if b.complete { Vec::new() } else { b.blocks.iter().filter(|(p, blk)| vw.get(*p) != *blk).map(|(p, _)| p.to_array()).collect() },
                growth: farm.map(|f| (f.growth.clamp(0.0, 1.0) * 100.0).round() as u8),
                turret: turret.zip(head).map(|(t, h)| TurretHead {
                    pos: pos(h.0),
                    aim: degrees(t.aim.x, t.aim.z).unwrap_or(0),
                    enabled: t.enabled,
                    range: round(t.stats.range, 10.0),
                    damage: round(t.stats.damage, 10.0),
                    interval: round(t.stats.fire_interval, 100.0),
                    health: mount.map_or(1.0, |m| round(crate::turrets::health(m, damage, registry, blocks), 100.0)),
                }),
                guns: b.guns.iter().filter_map(|g| guns.get(&g.0).copied()).collect(),
                smiths: forges.get(&id.0).copied(),
                route: routes.get(&id.0).cloned(),
                upgrading: b.upgrading,
            }),
        );
    }

    let mut q = world.query::<(&NetId, &Position, Option<&Owner>, Option<&crate::transport::Cart>, Option<&crate::transport::Boat>, Option<&crate::markets::Trader>, Option<&vs_physics::CharacterBody>)>();
    for (id, p, o, cart, boat, trader, body) in q.iter(world) {
        let (kind, cargo) = match (cart, boat, trader) {
            (_, _, Some(_)) => (VehicleKind::TradeCart, Vec::new()),
            (Some(c), _, _) => (VehicleKind::Cart, c.cargo.and_then(amount).into_iter().collect()),
            (_, Some(b), _) => (VehicleKind::Boat, amounts(&b.cargo)),
            _ => continue,
        };
        let heading = match boat {
            Some(b) => degrees(b.heading.x, b.heading.y),
            None => body.and_then(|b| degrees(b.velocity.x, b.velocity.z)),
        };
        out.insert(
            id.0,
            Thing::Vehicle(Vehicle {
                id: id.0,
                kind,
                owner: o.map(|o| o.0.0),
                pos: pos(p.0),
                cargo,
                heading,
                post: trader.map(|t| t.post.0),
                market: trader.map(|t| t.market),
                blocked: trader.is_some_and(|t| t.blocked),
            }),
        );
    }

    let mut q = world.query::<(&NetId, &crate::dynamite::Charge, &Owner)>();
    for (id, c, o) in q.iter(world) {
        out.insert(id.0, Thing::Charge(Charge { id: id.0, owner: o.0.0, at: [c.at.x, c.at.z], height: c.at.y, armed: c.armed, lit: c.fuse.is_some(), fuse: c.fuse.map(|f| round(f.max(0.0), 10.0)) }));
    }
    out.sort();
    out
}

/// Every thing by id, in id order: gathered unordered, then sorted once (a map built one by
/// one, thousands of units a turn in no order, took most of the time to make them).
#[derive(Default)]
struct Things(Vec<(u32, Thing)>);

impl Things {
    /// (Before [`Things::sort`].)
    fn insert(&mut self, id: u32, t: Thing) {
        self.0.push((id, t));
    }

    /// In id order; of two with one id, the one inserted last (as a map would keep).
    fn sort(&mut self) {
        self.0.sort_by_key(|(id, _)| *id);
        self.0.dedup_by(|later, kept| {
            if later.0 == kept.0 {
                std::mem::swap(later, kept);
                true
            } else {
                false
            }
        });
    }

    fn get(&self, id: &u32) -> Option<&Thing> {
        self.0.binary_search_by_key(id, |(i, _)| *i).ok().map(|i| &self.0[i].1)
    }

    fn contains_key(&self, id: &u32) -> bool {
        self.get(id).is_some()
    }

    fn iter(&self) -> impl Iterator<Item = (&u32, &Thing)> {
        self.0.iter().map(|(id, t)| (id, t))
    }
}

/// A player's own state now.
fn player(world: &mut World, p: PlayerId) -> Player {
    let population = crate::players::population::of(world, p);
    let mut q = world.query_filtered::<(&NetId, &Owner, Option<&crate::storage::Store>), With<crate::keep::KeepBuilding>>();
    let (keep_id, cellar) = q.iter(world).find(|(_, o, _)| o.0 == p).map_or((None, None), |(id, _, s)| (Some(id.0), s.cloned()));
    let k = &world.resource::<PerPlayer<crate::keep::Keep>>()[p];
    let keep = Keep {
        id: keep_id,
        area: Rect { min: [k.base.x - k.half, k.base.z - k.half], max: [k.base.x + k.half, k.base.z + k.half] },
        floor: k.base.y,
        level: k.level,
        hp: round(k.hp, 10.0),
        max_hp: round(k.max_hp, 10.0),
        upgrading: k.upgrading.map(|s| s.max(0.0).ceil() as u32),
        fallen: k.destroyed(),
        store: cellar.as_ref().map(|s| amounts(&s.items)).unwrap_or_default(),
        capacity: cellar.as_ref().map_or(0, |s| s.capacity),
        space: cellar.as_ref().map(space).unwrap_or_default(),
        muster: k.muster.map(|m| m.to_array()),
    };
    let waves = &world.resource::<PerPlayer<crate::enemy::Waves>>()[p];
    use crate::enemy::WavePhase as P;
    let (phase, seconds_left) = match waves.phase {
        P::Intermission { remaining } => (WavePhase::Waiting, Some(remaining.max(0.0).ceil() as u32)),
        P::Spawning { .. } => (WavePhase::Arriving, None),
        P::Fighting => (WavePhase::Fighting, None),
        P::GameOver => (WavePhase::Over, None),
    };
    let r = world.resource::<PerPlayer<crate::workshop::TurretUpgrades>>()[p];
    let offers = world
        .resource::<crate::exchange::Offers>()
        .open
        .iter()
        .filter(|o| o.from == p || o.to == p)
        .filter_map(|o| {
            let seconds_left = (o.until.saturating_sub(world.resource::<Time>().tick) as f32 / crate::FIXED_HZ) as u32;
            Some(Offer { id: o.id, from: o.from.0, to: o.to.0, give: amount(o.give)?, want: amount(o.want)?, seconds_left })
        })
        .collect();
    let stats = &world.resource::<PerPlayer<crate::stats::GameStats>>()[p];
    let market = world.resource::<crate::trade::Market>();
    let trades = crate::trade::GOODS
        .iter()
        .enumerate()
        .filter_map(|(i, &(r, _, _, gold))| Some(Trade { good: Resource::of(r)?, sell: market.sell_amount(i), buy: market.buy_amount(i), gold }))
        .collect();
    let produced = &world.resource::<PerPlayer<crate::resources::Stockpile>>()[p].1;
    let gathered = Resource::ALL.into_iter().map(|r| (r, produced.get(r.id()))).filter(|(_, n)| *n > 0).collect();
    Player {
        player: p.0,
        stock: amounts(&world.resource::<PerPlayer<crate::resources::Stockpile>>()[p].0),
        population: Population { units: population.units, queued: population.queued, cap: population.cap },
        keep,
        wave: Wave { number: waves.wave, phase, seconds_left },
        research: Research { damage: r.damage, range: r.range, fire_rate: r.fire_rate },
        offers,
        over: stats.over,
        won: stats.won,
        power: {
            let g = world.resource::<vs_power::PowerStats>().of(p.0 as u32);
            Power { supply: g.supply.round() as u32, demand: g.demand.round() as u32, short: g.unmet > 0.0 }
        },
        free_workers: world.resource::<PerPlayer<crate::orders::Orders>>()[p].free(),
        recall: world.resource::<PerPlayer<crate::workers::WorkerOrders>>()[p].recall,
        trades,
        stats: Stats {
            seconds: stats.survived_secs as u32,
            enemies_killed: stats.enemies_killed,
            workers_trained: stats.workers_trained,
            workers_lost: stats.workers_lost,
            soldiers_recruited: stats.soldiers_recruited,
            soldiers_lost: stats.soldiers_lost,
            buildings_built: stats.buildings_built,
            gathered,
        },
    }
}

/// Every player as everyone knows them.
fn summaries(world: &mut World) -> Vec<PlayerSummary> {
    let n = world.resource::<PerPlayer<crate::keep::Keep>>().0.len();
    let mut counts = vec![(0u32, 0u32); n];
    let mut q = world.query_filtered::<&Owner, With<crate::workers::Worker>>();
    for o in q.iter(world) {
        if let Some(c) = counts.get_mut(o.0.index()) {
            c.0 += 1;
        }
    }
    let mut q = world.query_filtered::<&Owner, With<crate::military::Soldier>>();
    for o in q.iter(world) {
        if let Some(c) = counts.get_mut(o.0.index()) {
            c.1 += 1;
        }
    }
    let (keeps, waves) = (world.resource::<PerPlayer<crate::keep::Keep>>(), world.resource::<PerPlayer<crate::enemy::Waves>>());
    let (names, presence, config) = (world.resource::<crate::players::PlayerNames>(), world.resource::<crate::players::PlayerPresence>(), world.resource::<crate::maps::GameConfig>());
    keeps
        .iter()
        .map(|(p, k)| {
            let w = waves.get(p);
            PlayerSummary {
                player: p.0,
                name: names.display(p),
                keep: Rect { min: [k.base.x - k.half, k.base.z - k.half], max: [k.base.x + k.half, k.base.z + k.half] },
                floor: k.base.y,
                height: k.height,
                hp: round(k.hp, 10.0),
                max_hp: round(k.max_hp, 10.0),
                fallen: k.destroyed() || w.is_some_and(|w| w.phase == crate::enemy::WavePhase::GameOver),
                away: !presence.here(p),
                team: (config.mode == crate::maps::MatchMode::LastKeepStanding).then(|| config.teams.get(p.index()).copied().unwrap_or(0)).filter(|t| *t > 0),
                workers: counts[p.index()].0,
                soldiers: counts[p.index()].1,
                wave: w.map_or(0, |w| w.wave),
                level: k.level,
            }
        })
        .collect()
}

/// Player `p`'s jobs, by id.
fn job_sites(world: &World, p: PlayerId) -> BTreeMap<u32, JobSite> {
    world.resource::<PerPlayer<crate::workers::Jobs>>()[p].board.iter().map(|(id, j)| (id.0, job_site(world, id.0, j))).collect()
}

/// Job `id` (`j`) as a player is told it.
fn job_site(world: &World, id: u32, j: &vs_jobs::Job<crate::workers::WorkJob>) -> JobSite {
    use crate::workers::WorkJob as W;
    let (at, reach) = match j.data {
        W::Dig(c) | W::Build(c, _) | W::Construct(c, _) | W::Harvest(c) => (c, 0),
        W::Chop(i) => world.resource::<crate::world::Forest>().trees.get(i).map_or((j.site.floor().as_ivec3(), 0), |t| (t.top(), t.leaf_radius)),
        _ => (j.site.floor().as_ivec3(), 0),
    };
    JobSite { id, kind: job_kind(&j.data), order: j.group, at: at.to_array(), reach }
}

/// A player's job panel now.
fn orders(world: &World, p: PlayerId) -> Vec<Order> {
    // Per order: jobs left, of them being worked on, and the sum of their sites.
    let mut left: BTreeMap<u32, (u32, u32, vs_core::glam::Vec3)> = BTreeMap::new();
    for (_, j) in world.resource::<PerPlayer<crate::workers::Jobs>>()[p].board.iter() {
        let e = left.entry(j.group).or_default();
        e.0 += 1;
        e.1 += j.claimed_by.is_some() as u32;
        e.2 += j.site;
    }
    world.resource::<PerPlayer<crate::orders::Orders>>()[p]
        .list
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let (left, busy, sum) = left.get(&o.id).copied().unwrap_or_default();
            let focus = (left > 0).then(|| (sum / left as f32).floor().to_array());
            Order { order: o.id, label: o.label.clone(), priority: i as u32, workers: o.reserved, max: o.cap, done: o.total.saturating_sub(left), total: o.total.max(left), permanent: o.permanent, busy, focus }
        })
        .collect()
}

fn players(world: &World) -> Vec<PlayerId> {
    (0..world.resource::<PerPlayer<crate::keep::Keep>>().0.len()).map(|i| PlayerId(i as u8)).collect()
}

/// Which players see what player `p` sees (their allies, and themselves).
fn allies(world: &World, p: PlayerId) -> Vec<bool> {
    let config = world.resource::<crate::maps::GameConfig>();
    let n = world.resource::<PerPlayer<crate::keep::Keep>>().0.len();
    let team = crate::military::team_of(config, p);
    (0..n).map(|q| crate::military::team_of(config, PlayerId(q as u8)) == team).collect()
}

/// Does player `p` see thing `t`: theirs or an ally's, or on a tile in their sight.
fn seen(vision: &crate::vision::Vision, p: PlayerId, allies: &[bool], t: &Thing) -> bool {
    let ally = |o: Option<u8>| o.is_some_and(|o| allies.get(o as usize).copied().unwrap_or(false));
    let tile = |q: &Pos| [q[0].floor() as i32, q[2].floor() as i32];
    match t {
        Thing::Unit(u) => ally(u.owner) || vision.sees(p, tile(&u.pos)),
        Thing::Vehicle(v) => ally(v.owner) || vision.sees(p, tile(&v.pos)),
        Thing::Building(b) => ally(Some(b.owner)) || vision.sees_area(p, b.area.min, b.area.max),
        Thing::Charge(c) => ally(Some(c.owner)) || vision.sees(p, c.at),
    }
}

/// The things player `p` sees, of `all`.
/// Is `b` just `a` somewhere else? (Field by field: no copy of the unit to compare.)
fn only_moved(a: &Unit, b: &Unit) -> bool {
    let Unit { id, kind, owner, pos: _, hp, max_hp, state, carrying, effects, guard } = b;
    (*id, owner, *hp, *max_hp, state, carrying, guard) == (a.id, &a.owner, a.hp, a.max_hp, &a.state, &a.carrying, &a.guard) && *kind == a.kind && *effects == a.effects
}

fn seen_by(world: &World, p: PlayerId, all: &Things) -> Vec<u32> {
    let (vision, allies) = (world.resource::<crate::vision::Vision>(), allies(world, p));
    all.iter().filter(|(_, t)| seen(vision, p, &allies, t)).map(|(id, _)| *id).collect()
}

/// How a thing differs from the last update.
enum Diff {
    Same,
    /// A unit that only walked: how far (hundredths of a block, see [`Moves`]).
    Moved([i32; 3]),
    Changed,
    /// Not there last time.
    New,
}

fn ensure_sight(world: &mut World) {
    crate::vision::ensure(world);
}

/// More sight changes than this in an update go as the player's whole sight instead.
const SIGHT_CHANGES_MAX: usize = 4096;

/// Player `p`'s whole sight.
fn sight_map(world: &World, p: PlayerId) -> SightMap {
    let b = *world.resource::<crate::world::WorldBounds>();
    let (lo, hi) = (b.min_block(), b.max_block());
    SightMap { origin: [lo.x, lo.z], width: (hi.x - lo.x + 1) as u32, depth: (hi.z - lo.z + 1) as u32, runs: world.resource::<crate::vision::Vision>().runs(p) }
}

/// Everything as it is now, for `p` starting to watch.
pub fn full(world: &mut World, p: PlayerId) -> State {
    ensure_sight(world);
    let all = things(world);
    let sight = sight_map(world, p);
    State {
        tick: world.resource::<Time>().tick,
        full: true,
        spawned: seen_by(world, p, &all).into_iter().filter_map(|id| all.get(&id).cloned()).collect(),
        changed: Vec::new(),
        moved: Moves::default(),
        gone: Vec::new(),
        hidden: Vec::new(),
        sight: Some(sight),
        sight_changes: SightChanges::default(),
        player: Some(player(world, p)),
        orders: Some(orders(world, p)),
        events: Vec::new(),
        players: Some(summaries(world)),
        jobs: job_sites(world, p).into_values().collect(),
        jobs_done: Vec::new(),
        shots: Some(shots(world, p)),
    }
}

/// Remembers what it last told each player, to tell them what changed.
pub struct Viewer {
    /// Every thing as the last update (or [`Viewer::watch`]) saw it. A player told of a thing
    /// last time was told it as it is here (they're told every change while they see it), so
    /// what changed is worked out once for everyone, not once a player.
    last: Things,
    /// Per player, the ids of the things they were last told of (in their sight, or theirs), in
    /// order.
    known: Vec<Vec<u32>>,
    players: Vec<(Player, Vec<Order>)>,
    /// Everyone's summaries, as last told.
    summaries: Vec<PlayerSummary>,
    /// Per player, the ids of the jobs on their board they were last told of.
    jobs: Vec<Vec<u32>>,
    /// Per player, the shots they were last told of.
    shots: Vec<Vec<Shot>>,
    /// Per player, whether they're told anything (the others' updates aren't worked out).
    watching: Vec<bool>,
    /// The step each unit made in the last update (those that moved): a player who was told
    /// it then thinks it walks on by that step (see [`Moves`]).
    steps: FastHashMap<u32, [i32; 3]>,
    /// Per player, the units they were last told of whole (in id order): they think those
    /// stand still, whatever step they made.
    whole: Vec<Vec<u32>>,
}

impl Viewer {
    /// Start from the game as it is now (what [`full`] gives each player now).
    pub fn new(world: &mut World) -> Self {
        ensure_sight(world);
        let all = things(world);
        let ps = players(world);
        let known: Vec<Vec<u32>> = ps.iter().map(|&p| seen_by(world, p, &all)).collect();
        let jobs = ps.iter().map(|&p| job_sites(world, p).into_keys().collect()).collect();
        let players = ps.iter().copied().map(|p| (player(world, p), orders(world, p))).collect();
        let summaries = summaries(world);
        let shots = ps.iter().map(|&p| shots(world, p)).collect();
        let watching = vec![true; ps.len()];
        // (Each player's first update lists everything whole.)
        let whole = known.clone();
        Self { last: all, known, players, summaries, jobs, shots, watching, steps: FastHashMap::default(), whole }
    }

    /// A viewer for nobody yet: each player is added by [`Viewer::watch`] (a match's players,
    /// of whom only those watching need their updates worked out).
    pub fn watching_none(world: &mut World) -> Self {
        ensure_sight(world);
        let ps = players(world);
        let players = ps.iter().copied().map(|p| (player(world, p), orders(world, p))).collect();
        let n = ps.len();
        Self { last: Things::default(), known: vec![Vec::new(); n], players, summaries: summaries(world), jobs: vec![Default::default(); n], shots: vec![Vec::new(); n], watching: vec![false; n], steps: FastHashMap::default(), whole: vec![Vec::new(); n] }
    }

    /// From now on tell player `p` what changes, starting from the game as it is now (what
    /// [`full`] gives them now).
    pub fn watch(&mut self, world: &mut World, p: PlayerId) {
        let i = p.index();
        if i >= self.watching.len() {
            return;
        }
        // (Between turns: the game is as the last update saw it, so the others' `known` still
        // matches `last`.)
        let all = things(world);
        self.known[i] = seen_by(world, p, &all);
        self.whole[i] = self.known[i].clone();
        self.last = all;
        self.jobs[i] = job_sites(world, p).into_keys().collect();
        self.players[i] = (player(world, p), orders(world, p));
        self.shots[i] = shots(world, p);
        self.watching[i] = true;
    }

    /// What changed since the last call (or since [`Viewer::new`]), for each player in order:
    /// only what they see. `effects`: the effects started meanwhile (drained by whoever drains
    /// them); `sight`: each player's sight changes since last time (`vision::refresh`), if any.
    pub fn update(&mut self, world: &mut World, effects: &[FxEvent], sight: Option<&[Vec<crate::vision::Change>]>) -> Vec<State> {
        let tick = world.resource::<Time>().tick;
        let all = things(world);
        let now_summaries = summaries(world);
        let summaries_changed = (now_summaries != self.summaries).then(|| {
            self.summaries = now_summaries.clone();
            now_summaries
        });
        // What changed since the last update, worked out once (in id order, as `all`).
        let diffs: Vec<Diff> = all
            .iter()
            .map(|(id, t)| match self.last.get(id) {
                None => Diff::New,
                Some(old) if old == t => Diff::Same,
                Some(Thing::Unit(a)) => match t {
                    Thing::Unit(b) if only_moved(a, b) => Diff::Moved(std::array::from_fn(|i| hundredths(b.pos[i]) - hundredths(a.pos[i]))),
                    _ => Diff::Changed,
                },
                Some(_) => Diff::Changed,
            })
            .collect();
        // The step each unit makes now.
        let mut steps = FastHashMap::default();
        for ((id, _), d) in all.iter().zip(&diffs) {
            if let Diff::Moved(by) = d
                && *by != [0; 3]
            {
                steps.insert(*id, *by);
            }
        }
        let mut out = Vec::new();
        for p in players(world) {
            // (Nobody to tell: nothing worked out.)
            if !self.watching.get(p.index()).copied().unwrap_or(true) {
                out.push(State { tick, ..Default::default() });
                continue;
            }
            let (vision, allies) = (world.resource::<crate::vision::Vision>(), allies(world, p));
            let tile = |q: Pos| [q[0].floor() as i32, q[2].floor() as i32];
            let mut events: Vec<Event> = effects
                .iter()
                .filter_map(|e| match *e {
                    FxEvent::Arrow { from, to } => (vision.sees(p, tile(pos(from))) || vision.sees(p, tile(pos(to)))).then(|| Event::Arrow { from: pos(from), to: pos(to) }),
                    FxEvent::Poof { pos: at, color } => vision.sees(p, tile(pos(at))).then(|| Event::Poof { at: pos(at), color: rgba(color) }),
                })
                .collect();
            if self.known.len() <= p.index() {
                self.known.resize(p.index() + 1, Vec::new());
            }
            let told = std::mem::take(&mut self.known[p.index()]);
            if self.whole.len() <= p.index() {
                self.whole.resize(p.index() + 1, Vec::new());
            }
            let told_whole = std::mem::take(&mut self.whole[p.index()]);
            let mut was_whole = told_whole.iter().copied().peekable();
            let mut in_full = Vec::new();
            // A unit walking on unlisted (see below).
            let mut walker = None;
            let (mut spawned, mut changed, mut moved, mut gone, mut hidden) = (Vec::new(), Vec::new(), Moves::default(), Vec::new(), Vec::new());
            let mut last_moved = 0u32;
            // What they see now, against what they were told (both in id order): new to them
            // goes whole, the rest as it changed for everyone (most of a big game stands still
            // or only walks).
            let mut now_ids: Vec<u32> = Vec::with_capacity(told.len());
            let mut k = 0;
            for ((id, t), diff) in all.iter().zip(&diffs) {
                // (Ids they were told of that come before this one: out of sight, or gone.)
                while k < told.len() && told[k] < *id {
                    hidden.push(told[k]);
                    k += 1;
                }
                let was_told = k < told.len() && told[k] == *id;
                k += usize::from(was_told);
                if !seen(vision, p, &allies, t) {
                    if was_told {
                        hidden.push(*id);
                    }
                    continue;
                }
                now_ids.push(*id);
                if !was_told {
                    spawned.push(t.clone());
                    in_full.push(*id);
                    continue;
                }
                // (What step they think it makes: none if they were last told it whole.)
                while was_whole.next_if(|w| w < id).is_some() {}
                let thinks = if was_whole.peek() == Some(id) { [0; 3] } else { self.steps.get(id).copied().unwrap_or([0; 3]) };
                match diff {
                    Diff::Same | Diff::Moved(_) => {
                        let by = if let Diff::Moved(by) = diff { *by } else { [0; 3] };
                        if by != thinks {
                            moved.push(id - last_moved, by);
                            last_moved = *id;
                        } else if by != [0; 3] && walker.is_none() {
                            walker = Some((*id, by));
                        }
                    }
                    Diff::Changed | Diff::New => {
                        if let (Some(Thing::Building(a)), Thing::Building(b)) = (self.last.get(id), t) {
                            if b.stage == Stage::Done && a.stage != Stage::Done {
                                events.push(Event::Built { id: *id });
                            }
                            if b.stage == Stage::Ruin && a.stage != Stage::Ruin {
                                events.push(Event::Destroyed { id: *id });
                            }
                        }
                        changed.push(t.clone());
                        in_full.push(*id);
                    }
                }
            }
            hidden.extend_from_slice(&told[k..]);
            // Of those no longer seen: gone from the game, or only out of sight.
            hidden.retain(|id| {
                if all.contains_key(id) {
                    return true;
                }
                gone.push(*id);
                if matches!(self.last.get(id), Some(Thing::Building(b)) if b.stage != Stage::Ruin) {
                    events.push(Event::Destroyed { id: *id });
                }
                false
            });
            // (An update in which units walk on lists one at least, so it isn't empty: empty
            // ones aren't sent, and nothing would walk on.)
            if moved.is_empty()
                && let Some((id, by)) = walker
            {
                moved.push(id, by);
            }
            self.known[p.index()] = now_ids;
            self.whole[p.index()] = in_full;
            // (Many changes at once, e.g. the whole map coming into sight when the game is over,
            // go as the whole sight: runs are far smaller.)
            let mine = sight.and_then(|s| s.get(p.index()));
            let whole = mine.is_some_and(|c| c.len() > SIGHT_CHANGES_MAX).then(|| sight_map(world, p));
            let sight_changes = if whole.is_some() { SightChanges::default() } else { mine.map_or_else(SightChanges::default, |c| SightChanges::of(c)) };

            let (pl, ord) = (player(world, p), orders(world, p));
            let mut player_changed = None;
            let mut orders_changed = None;
            match self.players.get_mut(p.index()) {
                Some((old_p, old_o)) => {
                    if pl != *old_p {
                        if pl.wave.number > old_p.wave.number {
                            events.push(Event::WaveStarted { player: p.0, wave: pl.wave.number });
                        }
                        if pl.over && !old_p.over {
                            events.push(Event::GameOver { player: p.0, won: pl.won });
                        }
                        *old_p = pl.clone();
                        player_changed = Some(pl);
                    }
                    if ord != *old_o {
                        *old_o = ord.clone();
                        orders_changed = Some(ord);
                    }
                }
                None => {
                    self.players.push((pl.clone(), ord.clone()));
                    (player_changed, orders_changed) = (Some(pl), Some(ord));
                }
            }
            // Jobs added and gone since last time.
            if self.jobs.len() <= p.index() {
                self.jobs.resize(p.index() + 1, Default::default());
            }
            // (Both in id order, merged: a big board holds thousands of jobs, of which a turn
            // adds and takes a few. Only the new are made into sites.)
            let told = &mut self.jobs[p.index()];
            let board = &world.resource::<PerPlayer<crate::workers::Jobs>>()[p].board;
            let (mut jobs, mut jobs_done, mut now) = (Vec::new(), Vec::new(), Vec::with_capacity(board.len()));
            let mut was = told.iter().copied().peekable();
            for (id, j) in board.iter() {
                while let Some(old) = was.next_if(|&old| old < id.0) {
                    jobs_done.push(old);
                }
                if was.next_if_eq(&id.0).is_none() {
                    jobs.push(job_site(world, id.0, j));
                }
                now.push(id.0);
            }
            jobs_done.extend(was);
            *told = now;
            if self.shots.len() <= p.index() {
                self.shots.resize(p.index() + 1, Vec::new());
            }
            let now_shots = shots(world, p);
            let shots_changed = (now_shots != self.shots[p.index()]).then(|| {
                self.shots[p.index()] = now_shots.clone();
                now_shots
            });
            out.push(State {
                tick,
                full: false,
                spawned,
                changed,
                moved,
                gone,
                hidden,
                sight: whole,
                sight_changes,
                player: player_changed,
                orders: orders_changed,
                events,
                players: summaries_changed.clone(),
                jobs,
                jobs_done,
                shots: shots_changed,
            });
        }
        self.last = all;
        self.steps = steps;
        out
    }
}

/// Blocks as a player is told them (the `Blocks` feed): on top of the world as the match's
/// config generates it, each `[x, y, z, block]` (block ids as the game's block registry numbers
/// them). The first (`full`) lists every block changed since then where the player sees; after
/// that, each turn's changes where they see, and blocks that changed out of their sight once
/// they come into sight (as they are then).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Blocks {
    /// The simulation tick it shows.
    pub tick: u64,
    pub full: bool,
    pub set: Vec<[i32; 4]>,
}

impl Blocks {
    pub fn is_empty(&self) -> bool {
        !self.full && self.set.is_empty()
    }
}

/// Blocks, as `(x, y, z)`.
type Cells = std::collections::BTreeSet<(i32, i32, i32)>;

/// Remembers, for each player watching the blocks, which changed out of their sight (by
/// column), to tell them once the column comes into sight.
pub struct BlockViewer {
    /// Per player: `None` until they watch.
    owed: Vec<Option<BTreeMap<(i32, i32), Cells>>>,
}

impl BlockViewer {
    /// From now on the world's block changes are logged for the players watching.
    pub fn new(world: &mut World) -> Self {
        ensure_sight(world);
        world.resource_mut::<vs_voxel::VoxelWorld>().start_replica_log();
        Self { owed: Vec::new() }
    }

    /// Every block changed so far that player `p` sees, for them starting to watch (the rest is
    /// owed to them).
    pub fn full(&mut self, world: &mut World, p: PlayerId) -> Blocks {
        ensure_sight(world);
        let (vw, vision) = (world.resource::<vs_voxel::VoxelWorld>(), world.resource::<crate::vision::Vision>());
        let mut owed: BTreeMap<(i32, i32), Cells> = BTreeMap::new();
        let mut set = Vec::new();
        for (c, b) in vw.changes() {
            if vision.sees(p, [c.x, c.z]) {
                set.push([c.x, c.y, c.z, b.0 as i32]);
            } else {
                owed.entry((c.x, c.z)).or_default().insert((c.x, c.y, c.z));
            }
        }
        if self.owed.len() <= p.index() {
            self.owed.resize(p.index() + 1, None);
        }
        self.owed[p.index()] = Some(owed);
        Blocks { tick: world.resource::<Time>().tick, full: true, set }
    }

    /// The blocks changed since the last call, as each player watching sees them (one per
    /// player, in order; empty for those not watching). `sight`: each player's sight changes
    /// since last time (`vision::refresh`).
    pub fn update(&mut self, world: &mut World, sight: Option<&[Vec<crate::vision::Change>]>) -> Vec<Blocks> {
        let tick = world.resource::<Time>().tick;
        let edits = world.resource_mut::<vs_voxel::VoxelWorld>().take_replica_log();
        let (vw, vision) = (world.resource::<vs_voxel::VoxelWorld>(), world.resource::<crate::vision::Vision>());
        let players = crate::players::count(world);
        if self.owed.len() < players {
            self.owed.resize(players, None);
        }
        let mut out = Vec::with_capacity(players);
        for (i, owed) in self.owed.iter_mut().enumerate().take(players) {
            let mut b = Blocks { tick, full: false, set: Vec::new() };
            if let Some(owed) = owed {
                let p = PlayerId(i as u8);
                // What changed out of sight earlier, now that it's in sight (as it is now)…
                for &(at, st) in sight.and_then(|s| s.get(i)).map_or(&[][..], |c| c.as_slice()) {
                    if st == crate::vision::VISIBLE
                        && let Some(cells) = owed.remove(&(at[0], at[1]))
                    {
                        b.set.extend(cells.into_iter().map(|(x, y, z)| [x, y, z, vw.get(vs_core::glam::IVec3::new(x, y, z)).0 as i32]));
                    }
                }
                // …then this turn's, those in sight.
                for &(c, id) in &edits {
                    if vision.sees(p, [c.x, c.z]) {
                        b.set.push([c.x, c.y, c.z, id.0 as i32]);
                    } else {
                        owed.entry((c.x, c.z)).or_default().insert((c.x, c.y, c.z));
                    }
                }
            }
            out.push(b);
        }
        out
    }
}
