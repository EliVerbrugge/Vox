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
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Event {
    /// An arrow or bolt flew (it has already hit).
    Arrow { from: Pos, to: Pos },
    /// A puff of smoke: a unit appeared or vanished, a block broke.
    Poof { at: Pos },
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
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct State {
    /// The simulation tick it shows.
    pub tick: u64,
    /// Lists every thing there is: forget any not listed.
    pub full: bool,
    /// New things.
    pub spawned: Vec<Thing>,
    /// Things that changed, each in full.
    pub changed: Vec<Thing>,
    /// Things that are gone (by id).
    pub gone: Vec<u32>,
    /// The player's own state, when it changed.
    pub player: Option<Player>,
    /// The job panel, when it changed.
    pub orders: Option<Vec<Order>>,
    pub events: Vec<Event>,
}

impl State {
    /// Nothing to tell.
    pub fn is_empty(&self) -> bool {
        self.spawned.is_empty() && self.changed.is_empty() && self.gone.is_empty() && self.player.is_none() && self.orders.is_none() && self.events.is_empty()
    }
}

fn round(v: f32, steps: f32) -> f32 {
    (v * steps).round() / steps
}

fn pos(p: vs_core::glam::Vec3) -> Pos {
    [round(p.x, 100.0), round(p.y, 100.0), round(p.z, 100.0)]
}

fn amounts(s: &Stock) -> Vec<Amount> {
    Resource::ALL.into_iter().map(|r| (r, s.get(r.id()))).filter(|(_, n)| *n > 0).collect()
}

fn amount((r, n): (ResourceId, u32)) -> Option<Amount> {
    Resource::of(r).map(|r| (r, n))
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
fn things(world: &mut World) -> BTreeMap<u32, Thing> {
    use crate::workers::Task;
    let mut out = BTreeMap::new();
    let hp = |h: Option<&vs_combat::Health>| h.map_or((0.0, 0.0), |h| (round(h.hp, 10.0), round(h.max, 10.0)));
    let moving = |b: Option<&vs_physics::CharacterBody>| b.is_some_and(|b| b.velocity.x * b.velocity.x + b.velocity.z * b.velocity.z > 0.01);

    let mut q = world.query::<(&NetId, &Position, &crate::workers::Worker, &Owner, Option<&vs_combat::Health>)>();
    let jobs = world.resource::<PerPlayer<crate::workers::Jobs>>();
    let ids: Vec<String> = world.resource::<crate::rules::RuleBook>().kinds.iter().map(|k| k.id.clone()).collect();
    let kind_id = |k: crate::rules::Kind| ids.get(k.0 as usize).cloned().unwrap_or_default();
    for (id, p, w, o, h) in q.iter(world) {
        let state = match w.task {
            _ if w.sheltered => UnitState::Sheltered,
            Task::Idle => UnitState::Idle,
            Task::Move | Task::Recall => UnitState::Moving,
            Task::Work(j) => jobs.0.get(o.0.index()).and_then(|b| b.board.get(j)).map_or(UnitState::Idle, |j| UnitState::Working(job_kind(&j.data))),
            Task::Fetch(_) => UnitState::Fetching,
            Task::Deliver => UnitState::Carrying,
        };
        let (hp, max_hp) = hp(h);
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind: kind_id(w.kind), owner: Some(o.0.0), pos: pos(p.0), hp, max_hp, state, carrying: w.carrying.and_then(amount) }));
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
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind: kind_id(s.kind), owner: Some(o.0.0), pos: pos(p.0), hp, max_hp, state, carrying: None }));
    }
    let mut q = world.query::<(&NetId, &Position, &crate::enemy::Enemy, Option<&vs_combat::Health>, Option<&vs_physics::CharacterBody>)>();
    for (id, p, e, h, b) in q.iter(world) {
        let kind = kind_id(e.kind);
        let (hp, max_hp) = hp(h);
        let state = if moving(b) { UnitState::Moving } else { UnitState::Idle };
        out.insert(id.0, Thing::Unit(Unit { id: id.0, kind, owner: None, pos: pos(p.0), hp, max_hp, state, carrying: None }));
    }

    // Goods still wanted by each blueprint (by its id).
    let mut wanted: BTreeMap<u32, Vec<Amount>> = BTreeMap::new();
    let mut q = world.query::<&crate::storage::Demand>();
    for d in q.iter(world) {
        if let crate::storage::DemandAction::Building(b) = d.action {
            wanted.insert(b, amounts(&d.needs));
        }
    }
    let structures = world.resource::<crate::rules::RuleBook>().clone();
    let mut q = world.query::<(&NetId, &crate::buildings::Building, &Owner, Has<crate::turrets::Ruin>, Has<crate::world_edits::Demolishing>, Option<&vs_power::Powered>, Option<&crate::storage::Store>)>();
    let vw = world.resource::<vs_voxel::VoxelWorld>();
    for (id, b, o, ruin, demolishing, powered, store) in q.iter(world) {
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
            }),
        );
    }

    let mut q = world.query::<(&NetId, &Position, Option<&Owner>, Option<&crate::transport::Cart>, Option<&crate::transport::Boat>, Option<&crate::markets::Trader>)>();
    for (id, p, o, cart, boat, trader) in q.iter(world) {
        let (kind, cargo) = match (cart, boat, trader) {
            (_, _, Some(_)) => (VehicleKind::TradeCart, Vec::new()),
            (Some(c), _, _) => (VehicleKind::Cart, c.cargo.and_then(amount).into_iter().collect()),
            (_, Some(b), _) => (VehicleKind::Boat, amounts(&b.cargo)),
            _ => continue,
        };
        out.insert(id.0, Thing::Vehicle(Vehicle { id: id.0, kind, owner: o.map(|o| o.0.0), pos: pos(p.0), cargo }));
    }

    let mut q = world.query::<(&NetId, &crate::dynamite::Charge, &Owner)>();
    for (id, c, o) in q.iter(world) {
        out.insert(id.0, Thing::Charge(Charge { id: id.0, owner: o.0.0, at: [c.at.x, c.at.z], height: c.at.y, armed: c.armed, lit: c.fuse.is_some() }));
    }
    out
}

/// A player's own state now.
fn player(world: &mut World, p: PlayerId) -> Player {
    let population = crate::players::population::of(world, p);
    let mut q = world.query_filtered::<(&NetId, &Owner), With<crate::keep::KeepBuilding>>();
    let keep_id = q.iter(world).find(|(_, o)| o.0 == p).map(|(id, _)| id.0);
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
        .filter_map(|o| Some(Offer { id: o.id, from: o.from.0, to: o.to.0, give: amount(o.give)?, want: amount(o.want)? }))
        .collect();
    let stats = &world.resource::<PerPlayer<crate::stats::GameStats>>()[p];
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
    }
}

/// A player's job panel now.
fn orders(world: &World, p: PlayerId) -> Vec<Order> {
    let mut left: BTreeMap<u32, u32> = BTreeMap::new();
    for (_, j) in world.resource::<PerPlayer<crate::workers::Jobs>>()[p].board.iter() {
        *left.entry(j.group).or_default() += 1;
    }
    world.resource::<PerPlayer<crate::orders::Orders>>()[p]
        .list
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let left = left.get(&o.id).copied().unwrap_or(0);
            Order { order: o.id, label: o.label.clone(), priority: i as u32, workers: o.reserved, max: o.cap, done: o.total.saturating_sub(left), total: o.total.max(left), permanent: o.permanent }
        })
        .collect()
}

fn players(world: &World) -> Vec<PlayerId> {
    (0..world.resource::<PerPlayer<crate::keep::Keep>>().0.len()).map(|i| PlayerId(i as u8)).collect()
}

/// Everything as it is now, for `p` starting to watch.
pub fn full(world: &mut World, p: PlayerId) -> State {
    State {
        tick: world.resource::<Time>().tick,
        full: true,
        spawned: things(world).into_values().collect(),
        changed: Vec::new(),
        gone: Vec::new(),
        player: Some(player(world, p)),
        orders: Some(orders(world, p)),
        events: Vec::new(),
    }
}

/// Remembers what it last told the players, to tell them what changed.
pub struct Viewer {
    things: BTreeMap<u32, Thing>,
    players: Vec<(Player, Vec<Order>)>,
}

impl Viewer {
    /// Start from the game as it is now (what [`full`] gives a player now).
    pub fn new(world: &mut World) -> Self {
        let players = players(world).into_iter().map(|p| (player(world, p), orders(world, p))).collect();
        Self { things: things(world), players }
    }

    /// What changed since the last call (or since [`Viewer::new`]), for each player in order.
    /// `effects`: the effects started meanwhile (the simulation's `Effects`, drained by
    /// whoever drains them).
    pub fn update(&mut self, world: &mut World, effects: &[FxEvent]) -> Vec<State> {
        let tick = world.resource::<Time>().tick;
        let now = things(world);
        let (mut spawned, mut changed, mut gone, mut events) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for e in effects {
            events.push(match *e {
                FxEvent::Arrow { from, to } => Event::Arrow { from: pos(from), to: pos(to) },
                FxEvent::Poof { pos: at, .. } => Event::Poof { at: pos(at) },
            });
        }
        for (id, t) in &now {
            match self.things.get(id) {
                None => spawned.push(t.clone()),
                Some(old) if old != t => {
                    if let (Thing::Building(a), Thing::Building(b)) = (old, t) {
                        if b.stage == Stage::Done && a.stage != Stage::Done {
                            events.push(Event::Built { id: *id });
                        }
                        if b.stage == Stage::Ruin && a.stage != Stage::Ruin {
                            events.push(Event::Destroyed { id: *id });
                        }
                    }
                    changed.push(t.clone());
                }
                Some(_) => {}
            }
        }
        for (id, old) in &self.things {
            if !now.contains_key(id) {
                gone.push(*id);
                if matches!(old, Thing::Building(b) if b.stage != Stage::Ruin) {
                    events.push(Event::Destroyed { id: *id });
                }
            }
        }
        self.things = now;

        let mut out = Vec::new();
        for p in players(world) {
            let (pl, ord) = (player(world, p), orders(world, p));
            let mut events = events.clone();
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
            out.push(State { tick, full: false, spawned: spawned.clone(), changed: changed.clone(), gone: gone.clone(), player: player_changed, orders: orders_changed, events });
        }
        out
    }
}
