//! Workers and their jobs: digging, felling trees, hauling to drop-offs, building blueprints.
//!
//! Player designations become jobs on a [`JobBoard`]. Idle workers claim the nearest job they
//! can do, walk there (A*), work, and carry what they gathered to the nearest store with room
//! (see [`crate::storage`]). Building walls and supplying demands fetch goods from the nearest
//! store that has them.

use std::collections::{HashMap, HashSet};

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_core::{Aabb, App, NetId, NetIds, Plugin, Position, Time};
use vs_economy::{Cost, ResourceId};
use vs_jobs::{JobBoard, JobId};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::commands::DesignationKind;
use crate::effects::Effects;
use crate::orders::Orders;
use crate::military::{Friendly, Selectable, Soldier};
use crate::stats::GameStats;
use crate::keep::Keep;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::storage::{Demand, Store};
use crate::nav::{Goal, Navigation};
use crate::buildings::{Building, Farm, harvest_yield};
use crate::resources::{FOOD, STONE, Stockpile, WOOD};
use crate::world::{Blocks, Forest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WorkJob {
    Dig(IVec3),
    /// Index into [`Forest::trees`].
    Chop(usize),
    /// Place a block, fetching its material from a drop-off first (walls, stairs).
    Build(IVec3, BlockId),
    /// Place a block of an already-paid-for building blueprint (no hauling).
    Construct(IVec3, BlockId),
    /// Harvest the ripe farm whose footprint starts at this corner.
    Harvest(IVec3),
    /// Carry this much of a resource from storage to the demand with this id.
    Supply(NetId, ResourceId, u32),
    /// Forge a bar at the blacksmith whose footprint starts at this corner.
    Smith(IVec3),
    /// Fetch this much of a resource from storage and hand it to the worker with this id: a
    /// builder working far from storage (see [`HANDOFF_DISTANCE`]) keeps building while others
    /// keep it supplied.
    Bring(NetId, ResourceId, u32),
}

/// The job board plus the set of voxels already designated (so designations don't duplicate).
/// (One per player, in `PerPlayer<Jobs>`.)
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Jobs {
    pub board: JobBoard<WorkJob>,
    /// Lookup only (never iterated), so a HashSet doesn't affect determinism.
    #[serde(skip)]
    reserved: HashSet<IVec3>,
}

impl Jobs {
    pub(crate) fn rebuild_reserved(&mut self, forest: &Forest) {
        self.reserved = self.board.iter().map(|(_, j)| job_key(&j.data, forest)).collect();
    }

    pub fn is_reserved(&self, p: IVec3) -> bool {
        self.reserved.contains(&p)
    }
}

fn job_key(job: &WorkJob, forest: &Forest) -> IVec3 {
    match *job {
        WorkJob::Dig(p) | WorkJob::Build(p, _) | WorkJob::Construct(p, _) | WorkJob::Harvest(p) => p,
        WorkJob::Chop(i) => forest.trees[i].base,
        // Supply trips, deliveries to builders and forging don't occupy a voxel.
        WorkJob::Supply(..) | WorkJob::Bring(..) | WorkJob::Smith(_) => IVec3::MIN,
    }
}

/// Blueprint cells may hold air, water or foliage; workers build over them.
fn replaceable(world: &VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, p: IVec3) -> bool {
    let b = world.get(p);
    b.is_air() || reg.is_liquid(b) || blocks.is_leaves(b)
}

/// A block can be placed if something solid is below it or beside it (so roofs can be built
/// out from their posts).
fn supported(world: &VoxelWorld, reg: &BlockRegistry, p: IVec3) -> bool {
    // (From above too: a pier or arch hangs from the bridge deck.)
    [IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y].iter().any(|&d| reg.is_solid(world.get(p + d)))
}

/// Post construction jobs for a building blueprint.
pub fn post_construction(world: &mut World, player: PlayerId, label: &str, blocks: &[(IVec3, BlockId)]) {
    post_construction_in(world, player, None, label, blocks);
}

/// Post construction jobs into order `group` (made again if it was retired meanwhile), or a
/// new order.
pub fn post_construction_in(world: &mut World, player: PlayerId, group: Option<u32>, label: &str, blocks: &[(IVec3, BlockId)]) {
    let group = match group.filter(|g| *g != 0) {
        Some(g) => {
            world.resource_mut::<PerPlayer<Orders>>()[player].ensure(g, label, blocks.len() as u32);
            g
        }
        None => world.resource_mut::<PerPlayer<Orders>>()[player].create(label, blocks.len() as u32),
    };
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        for &(p, b) in blocks {
            jobs.board.post_in(group, WorkJob::Construct(p, b), p.as_vec3() + Vec3::splat(0.5));
        }
        jobs.rebuild_reserved(world.resource::<Forest>());
    });
}

/// Post a harvest job for the farm at `origin`.
pub fn post_harvest(jobs: &mut Jobs, origin: IVec3, site: Vec3) {
    if jobs.reserved.insert(origin) {
        jobs.board.post_in(crate::orders::HARVEST_ORDER, WorkJob::Harvest(origin), site);
    }
}

/// Run `f` with a read-only [`Planner`] over the current world.
pub fn with_planner<R>(world: &mut World, player: PlayerId, f: impl FnOnce(&Planner) -> R) -> R {
    let docks = crate::buildings::dock_centres(world, player);
    world.resource_scope(|world, all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &all_jobs[player];
        f(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest: world.resource::<Forest>(),
            keep: &world.resource::<PerPlayer<Keep>>()[player],
            keeps: &world.resource::<PerPlayer<Keep>>().0,
            jobs,
            docks: &docks,
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Task {
    Idle,
    /// Walking to a player-ordered spot.
    Move,
    Work(JobId),
    /// Getting building material for a job from a drop-off.
    Fetch(JobId),
    Deliver,
    /// Heading into the keep to shelter.
    Recall,
}

/// Standing orders for a player's workers (in `PerPlayer<WorkerOrders>`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkerOrders {
    /// Everyone shelters in the keep (and stays there) while true.
    pub recall: bool,
    keep_column: IVec2,
    keep_radius: i32,
}

#[derive(Component, Debug, serde::Serialize, serde::Deserialize)]
pub struct Worker {
    pub task: Task,
    pub carrying: Option<(ResourceId, u32)>,
    #[serde(skip)]
    path: Vec<Vec3>,
    #[serde(skip)]
    work_left: f32,
    #[serde(skip)]
    stuck: f32,
    #[serde(skip)]
    repaths: u32,
    /// Don't look for a job again before this tick (nothing was found last time).
    #[serde(skip)]
    next_search: u64,
    /// Seconds spent waiting for a build cell to clear.
    #[serde(skip)]
    blocked: f32,
    /// Jobs in a row it couldn't find a way to (to notice being stuck in a hollow).
    #[serde(skip)]
    dead_ends: u32,
    /// Inside the keep: hidden, safe, not working.
    pub sheltered: bool,
    /// Seconds since this worker last took damage (for healing).
    #[serde(skip)]
    calm: f32,
    #[serde(skip)]
    last_hp: f32,
    /// The order it last took a job from (0 = none): it counts toward that order's workers
    /// until it takes a job elsewhere.
    #[serde(skip)]
    last_order: u32,
    /// Ticks spent looking for work without being given any (see [`PATIENCE_TICKS`]).
    #[serde(skip)]
    idle_ticks: u32,
    /// Seconds spent waiting for goods another worker is bringing (see [`WorkJob::Bring`]).
    #[serde(skip)]
    waiting: f32,
}

impl Worker {
    pub(crate) fn new() -> Self {
        Self {
            task: Task::Idle,
            carrying: None,
            path: Vec::new(),
            work_left: 0.0,
            stuck: 0.0,
            repaths: 0,
            next_search: 0,
            blocked: 0.0,
            dead_ends: 0,
            sheltered: false,
            calm: 0.0,
            last_hp: WORKER_HP,
            last_order: 0,
            idle_ticks: 0,
            waiting: 0.0,
        }
    }

    pub fn has_path(&self) -> bool {
        !self.path.is_empty()
    }

    /// The order it works for (0: none yet): the one it last took a job from, also while it
    /// carries the goods back or looks for the next job.
    pub fn order(&self) -> u32 {
        self.last_order
    }
}

pub const CARRY_CAPACITY: u32 = 5;
/// A builder whose work is further than this from the nearest store with its material takes
/// a full load of it, and others bring it more (see [`WorkJob::Bring`]) rather than it walking
/// back for every block.
pub const HANDOFF_DISTANCE: f32 = 24.0;
/// Seconds a builder waits for goods being brought before fetching them itself: while nobody
/// has taken the delivery, and in all.
const WAIT_UNTAKEN: f32 = 20.0;
const WAIT_IN_ALL: f32 = 90.0;
/// How close (blocks, feet to feet) a worker must be to hand goods over.
const HANDOFF_REACH: f32 = 3.0;
const SPEED: f32 = 4.2;
const JUMP_SPEED: f32 = 8.5;
/// Hauling out of the water up a bank two blocks high (as soldiers do).
const CLIMB_OUT_SPEED: f32 = 12.0;
const REACH_XZ: f32 = 2.4;
const REACH_OVER_XZ: f32 = 2.9;
const REACH_OVER_Y: f32 = 5.4;
/// (Body centre to block: the reach goals let a builder's feet be up to three blocks above a
/// block (a pier's foot from a deck), and it may stand a block higher on a step's edge.)
const REACH_Y: f32 = 4.4;
/// A worker takes over a claimed dig block if it is at least this much closer than the claimer.
const TAKEOVER_MARGIN: f32 = 6.0;
/// Jobs this close to a job, in the same order, make up the work a worker there is part of.
const CLUSTER_RADIUS: f32 = 8.0;
/// Seconds an idle worker must save the cluster by walking over, or it stays out of the way.
const DISPATCH_MARGIN: f32 = 1.0;
/// Jobs an idle worker turns down as not worth the walk before it looks elsewhere.
const MAX_DECLINES: usize = 3;
/// A worker with nothing to do for this long (5 s) stops weighing the walk and takes the nearest
/// job. The weighing assumes the workers beside a job get to it; if they don't (they're held up,
/// or busy with something else), nobody must be left waiting for them for ever.
const PATIENCE_TICKS: u32 = 150;
pub const WORKER_HP: f32 = 10.0;
pub const WORKER_HALF: Vec3 = Vec3::new(0.3, 0.6, 0.3);
/// Seconds without damage before a worker starts healing, and the rates (hp per second).
const HEAL_DELAY: f32 = 6.0;
const HEAL_RATE: f32 = 0.5;
const SHELTER_HEAL_RATE: f32 = 2.0;
/// Ticks to wait before offering a job again after a worker couldn't reach it.
const RETRY_TICKS: u64 = 150;

pub fn train_cost() -> Cost {
    Cost::of(&[(FOOD, 20)])
}

pub fn wall_cost() -> (ResourceId, u32) {
    (STONE, 1)
}

pub struct WorkersPlugin;

impl Plugin for WorkersPlugin {
    fn build(&self, app: &mut App) {
        let keeps = app.world.resource::<PerPlayer<Keep>>().clone();
        app.world.insert_resource(PerPlayer::<Jobs>::new(keeps.len()));
        let orders = keeps.0.iter().map(|keep| WorkerOrders { recall: false, keep_column: IVec2::new(keep.base.x, keep.base.z), keep_radius: keep.half + 1 }).collect();
        app.world.insert_resource(PerPlayer::<WorkerOrders>(orders));
        app.world.init_resource::<PhysicsConfig>();
        // What each player starts with (the lobby's choice in a match).
        let start = app.world.get_resource::<crate::maps::GameConfig>().map(|c| c.start).unwrap_or_default();
        for (player, keep) in keeps.iter() {
            let n = start.workers.max(1) as usize;
            for i in 0..n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                let p = keep.spawn_point(a);
                spawn_worker(&mut app.world, player, p);
            }
            for i in 0..start.soldiers as usize {
                let a = (i as f32 + 0.5) / start.soldiers as f32 * std::f32::consts::TAU;
                let near = keep.spawn_point(a);
                let ground = app.world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
                let id = app.world.resource_mut::<NetIds>().allocate();
                crate::military::spawn_soldier(&mut app.world, player, id, Vec3::new(near.x, ground + 0.05, near.z), crate::military::SOLDIER_HP);
            }
        }
        app.fixed.add_systems(worker_ai.in_set(SimSet::Act));
        app.fixed.add_systems((validate_jobs, worker_deaths).in_set(SimSet::Cleanup));
    }
}

/// (Public for tests and tools that need more hands than the keep starts with.)
pub fn spawn_worker(world: &mut World, owner: PlayerId, near: Vec3) {
    let ground = world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
    let pos = Vec3::new(near.x, ground + 0.05, near.z);
    let id = world.resource_mut::<NetIds>().allocate();
    world.spawn((
        Worker::new(),
        id,
        Owner(owner),
        Friendly,
        Selectable,
        CharacterBody::new(pos, WORKER_HALF),
        Position(pos),
        Health::new(WORKER_HP),
    ));
    if let Some(mut fx) = world.get_resource_mut::<Effects>() {
        fx.poof(pos + Vec3::Y * 0.6, [0.95, 0.92, 0.8, 1.0]);
    }
}

// ---------------------------------------------------------------------------------------------
// Command handlers (called from `commands::apply_commands`)
// ---------------------------------------------------------------------------------------------

/// Largest side of a designation rectangle or wall line, in blocks (more than the biggest map,
/// so in practice no limit).
pub const MAX_AREA: i32 = 1024;
/// Bridges get a pier about this often (blocks), arches between.
pub const BRIDGE_SPAN: i32 = 8;
/// Solid blocks a tunnel keeps between its ceiling and the bed of the water above.
pub const TUNNEL_ROOF: i32 = 2;
/// How far a bridge over water arches up in the middle (blocks), so boats fit underneath.
pub const BRIDGE_ARCH: i32 = 3;

pub fn clamp_rect(min: IVec2, max: IVec2) -> (IVec2, IVec2) {
    let (lo, hi) = (min.min(max), min.max(max));
    (lo, hi.min(lo + IVec2::splat(MAX_AREA - 1)))
}

fn in_rect(c: IVec2, lo: IVec2, hi: IVec2) -> bool {
    c.cmpge(lo).all() && c.cmple(hi).all()
}

/// Most blocks one dig order may designate.
pub const MAX_DIG_BLOCKS: usize = 50_000;
/// Levelling fills holes at most this deep (a cliff or a lake isn't filled in one go).
pub const MAX_LEVEL_FILL: i32 = 12;

/// Ticks an idle worker who found no job waits before looking again (scanning every job each
/// tick is costly with big orders).
const SEARCH_BACKOFF_TICKS: u64 = 15;
/// A worker with goods and no way to any store looks again after this long.
const DELIVER_RETRY_TICKS: u64 = 60;
/// A job nobody can get to: its order's jobs this close (blocks) wait too.
const UNREACHABLE_NEAR: f32 = 6.0;
/// Idle workers look for work on every third tick (see `worker_ai`).
const SEARCH_EVERY_TICKS: u64 = 3;
/// After finding nothing to do, a worker waits this long (and up to as long again, by its id)
/// before looking again.
const IDLE_BACKOFF_TICKS: u64 = 8;
/// ...only with more jobs than this on the board (below it, scanning is cheap).
const BACKOFF_ABOVE_JOBS: usize = 2000;
/// Job searches allowed per tick across all workers on a big board.
const SEARCHES_PER_TICK: u32 = 1;

/// Seconds a builder waits for its cell to clear before giving the job back.
const BLOCKED_GIVE_UP: f32 = 2.0;

/// The result of planning an excavation.
#[derive(Debug, Clone)]
pub struct DigPlan {
    /// Blocks to remove.
    pub blocks: Vec<IVec3>,
    /// Per column, the height the ground will end up at (the ramp's steps differ from `floor`).
    pub floors: Vec<(IVec2, i32)>,
    pub floor: i32,
    /// The steps reach the floor (else the pit is too deep for its rim: nobody could climb
    /// out, and the order is refused).
    pub steps_ok: bool,
    /// How deep a pit this size can be and still have steps to its floor (blocks).
    pub max_depth: i32,
}

/// Read-only view of what designations need. Shared by the command handlers (which post the
/// jobs) and the controls (which preview and summarise an order before it is confirmed), so the
/// two can never disagree.
pub struct Planner<'a> {
    pub world: &'a VoxelWorld,
    pub reg: &'a BlockRegistry,
    pub blocks: &'a Blocks,
    pub nav: &'a Navigation,
    pub forest: &'a Forest,
    pub keep: &'a Keep,
    /// Every player's keep (nothing may be built close round any of them).
    pub keeps: &'a [Keep],
    pub jobs: &'a Jobs,
    /// Centres of the player's finished docks (naval turrets go near one).
    pub docks: &'a [IVec2],
}

/// Nothing may be built within this many blocks of any keep (its approach stays open).
pub const KEEP_CLEARANCE: f32 = 4.0;

impl Planner<'_> {
    /// Is column `c` too close to a keep to build on (see [`KEEP_CLEARANCE`])? Or in one.
    pub fn near_keep(&self, c: IVec2) -> bool {
        let p = Vec3::new(c.x as f32 + 0.5, 0.0, c.y as f32 + 0.5);
        self.keeps.iter().any(|k| k.distance_xz(p) < KEEP_CLEARANCE)
    }

    /// Is column `c` part of a keep?
    pub fn in_keep(&self, c: IVec2) -> bool {
        let p = Vec3::new(c.x as f32 + 0.5, 0.0, c.y as f32 + 0.5);
        self.keeps.iter().any(|k| k.distance_xz(p) < 0.5)
    }

    /// Excavate the rectangle down to `floor`: every diggable block at or above that height
    /// goes, so the whole area ends up level (lower parts of the area are dug too).
    ///
    /// Pits deeper than one block keep an earth staircase along the edge nearest the keep
    /// (one block lower per column), so units can walk in and out.
    pub fn dig_plan(&self, min: IVec2, max: IVec2, floor: i32) -> DigPlan {
        let (lo, hi) = clamp_rect(min, max);
        let mut floors: Vec<(IVec2, i32)> = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                floors.push((IVec2::new(x, z), floor));
            }
        }

        // Ramp along the edge closest to the keep, descending from one end.
        let keep = IVec2::new(self.keep.base.x, self.keep.base.z).as_vec2();
        let edges = [
            (IVec2::new(lo.x, lo.y), IVec2::X, -IVec2::Y),         // north edge, walks +x, outside is -z
            (IVec2::new(lo.x, hi.y), IVec2::X, IVec2::Y),          // south
            (IVec2::new(lo.x, lo.y), IVec2::Y, -IVec2::X),         // west
            (IVec2::new(hi.x, lo.y), IVec2::Y, IVec2::X),          // east
        ];
        let size = hi - lo + IVec2::ONE;
        let (start, along, outward) = *edges
            .iter()
            .min_by(|a, b| {
                let mid = |e: &(IVec2, IVec2, IVec2)| {
                    let len = if e.1.x != 0 { size.x } else { size.y };
                    (e.0.as_vec2() + e.1.as_vec2() * (len as f32 - 1.0) * 0.5).distance_squared(keep)
                };
                mid(a).total_cmp(&mid(b))
            })
            .unwrap();
        // The steps start by that edge and, for a pit deeper than the edge is long, carry on round
        // the pit's rim (one block lower per column) until they reach the floor, so even a deep,
        // narrow pit has a way out. A pit deeper than its rim is long can't have steps all the
        // way down: refused.
        let rim_len = rim_cells(lo, hi).len() as i32;
        let outside_y = self.nav.surface_at(start + outward).map(|s| s.y);
        let max_depth = rim_len;
        let steps_ok = outside_y.is_none_or(|outside| outside - 1 - floor < rim_len);
        if let Some(outside) = outside_y
            && outside - floor > 1
        {
            // The rim, walked round from `start` heading `along` first.
            let rim = rim_cells(lo, hi);
            if let Some(at) = rim.iter().position(|c| *c == start) {
                let n = rim.len();
                let forward = n > 1 && rim[(at + 1) % n] == start + along;
                for i in 0..n {
                    let c = if forward { rim[(at + i) % n] } else { rim[(at + n - i % n) % n] };
                    let step = (outside - 1 - i as i32).max(floor);
                    if let Some(f) = floors.iter_mut().find(|(col, _)| *col == c) {
                        f.1 = f.1.max(step);
                    }
                    if step == floor {
                        break;
                    }
                }
            }
        }

        let mut blocks = Vec::new();
        for &(c, f) in &floors {
            let Some(top) = self.nav.surface_at(c) else { continue };
            for y in f..top.y {
                let p = IVec3::new(c.x, y, c.y);
                let b = self.world.get(p);
                let def = self.reg.get(b);
                let diggable = def.solid && def.hardness > 0 && !self.blocks.is_log(b) && !self.blocks.is_player_built(b);
                if diggable && !self.jobs.reserved.contains(&p) {
                    blocks.push(p);
                }
            }
            if blocks.len() >= MAX_DIG_BLOCKS {
                blocks.truncate(MAX_DIG_BLOCKS);
                break;
            }
        }
        DigPlan { blocks, floors, floor, steps_ok, max_depth }
    }

    /// Level the rectangle to standing height `height`: every diggable block at or above it
    /// goes, and every hole below it is filled with earth (from the real bottom: through water
    /// too, so a pond's edge can be filled in). Returns (blocks to dig, cells to fill).
    pub fn level_plan(&self, min: IVec2, max: IVec2, height: i32) -> (Vec<IVec3>, Vec<IVec3>) {
        let (lo, hi) = clamp_rect(min, max);
        let (mut dig, mut fill) = (Vec::new(), Vec::new());
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let c = IVec2::new(x, z);
                let Some(top) = self.nav.surface_at(c) else { continue };
                for y in height..top.y {
                    let p = IVec3::new(x, y, z);
                    let b = self.world.get(p);
                    let def = self.reg.get(b);
                    if def.solid && def.hardness > 0 && !self.blocks.is_log(b) && !self.blocks.is_player_built(b) && !self.jobs.reserved.contains(&p) {
                        dig.push(p);
                    }
                }
                // Filling: down through water to the ground, at most this deep.
                let open = |p: IVec3| {
                    let b = self.world.get(p);
                    b.is_air() || self.reg.is_liquid(b) || self.blocks.is_leaves(b)
                };
                let mut bottom = top.y;
                while bottom > height - MAX_LEVEL_FILL && open(IVec3::new(x, bottom - 1, z)) {
                    bottom -= 1;
                }
                for y in bottom..height {
                    let p = IVec3::new(x, y, z);
                    if open(p) && !self.jobs.reserved.contains(&p) {
                        fill.push(p);
                    }
                }
            }
            if dig.len() + fill.len() >= MAX_DIG_BLOCKS {
                break;
            }
        }
        (dig, fill)
    }

    /// Standing trees whose trunk is in the rectangle.
    pub fn chop_targets(&self, min: IVec2, max: IVec2) -> Vec<usize> {
        let (lo, hi) = clamp_rect(min, max);
        (self.forest.trees.iter().enumerate())
            .filter(|(_, t)| {
                in_rect(IVec2::new(t.base.x, t.base.z), lo, hi)
                    && t.standing(self.world, |b| self.blocks.is_log(b))
                    && !self.jobs.reserved.contains(&t.base)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// A bridge along the line, level with the higher bank: a paved deck three blocks wide with
    /// a parapet along each side (taller posts every few blocks), stone piers down to the
    /// ground or riverbed every [`BRIDGE_SPAN`] blocks, and arches springing from each pier
    /// and bank. Can span water and gaps.
    pub fn bridge_targets(&self, from: IVec2, to: IVec2) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        let (Some(a), Some(b)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return out };
        // Level with the higher bank, and clear of the water.
        let deck = (a.y.max(b.y) - 1).max(crate::world::WATER_LEVEL + 1);
        let cols: Vec<IVec2> = line(from, to).into_iter().take(MAX_AREA as usize).collect();
        let n = cols.len() as i32;
        let d = to - from;
        // Across the bridge.
        let side = if d.x.abs() >= d.y.abs() { IVec2::Y } else { IVec2::X };
        let free = |p: IVec3| {
            let blk = self.world.get(p);
            (blk.is_air() || self.reg.is_liquid(blk) || self.blocks.is_leaves(blk)) && !self.jobs.reserved.contains(&p)
        };
        let (paving, stone) = (self.blocks.stone_bricks, self.blocks.wall);
        let mut seen = std::collections::BTreeSet::new();
        let mut put = |p: IVec3, blk: BlockId| {
            if free(p) && !self.near_keep(IVec2::new(p.x, p.z)) && seen.insert((p.x, p.y, p.z)) {
                out.push((p, blk));
            }
        };
        let at = |c: IVec2, across: i32, y: i32| {
            let q = c + side * across;
            IVec3::new(q.x, y, q.y)
        };
        // Piers: evenly spaced, none right at the banks.
        let piers: Vec<i32> = if n > BRIDGE_SPAN + 2 {
            let count = (n - 2) / BRIDGE_SPAN;
            let step = n as f32 / (count + 1) as f32;
            (1..=count).map(|k| (k as f32 * step).round() as i32).collect()
        } else {
            Vec::new()
        };
        // Over water the deck arches up between supports (a block per column away from the columns
        // next to a pier or bank, at most `BRIDGE_ARCH`), leaving headroom for boats. Piers and banks stay at
        // the base level, where builders can reach down their blocks.
        let wet = n >= 10 && cols.iter().any(|&c| self.nav.is_water(c));
        let support_dist = |i: i32| piers.iter().map(|&p| (p - i).abs()).chain([i, n - 1 - i]).min().unwrap_or(0);
        // (Flat for a column either side of a support, so the pier's blocks stay within a builder's reach.)
        let rise = |i: i32| if wet { (support_dist(i) - 1).clamp(0, BRIDGE_ARCH) } else { 0 };
        for (i, &c) in cols.iter().enumerate() {
            let i = i as i32;
            let deck = deck + rise(i);
            for across in -1..=1 {
                put(at(c, across, deck), paving);
            }
            // Parapets on both edges, with a taller post every few blocks and at the ends.
            let post = i == 0 || i == n - 1 || i % 4 == 0;
            for across in [-2, 2] {
                put(at(c, across, deck), paving);
                put(at(c, across, deck + 1), stone);
                if post {
                    put(at(c, across, deck + 2), stone);
                }
            }
            // Supports: the banks (ends) and piers. Each column's distance to the nearest one
            // shapes the arches under the deck.
            let to_support = support_dist(i);
            if piers.contains(&i) {
                // A pier, as wide as the deck, down to solid ground. In a river it's built down
                // to the waterline: the stone placed there sinks a foundation to the bed.
                for across in -2..=2 {
                    for depth in 1..=32 {
                        let p = at(c, across, deck - depth);
                        if !free(p) {
                            break;
                        }
                        put(p, stone);
                        if self.reg.is_liquid(self.world.get(p)) {
                            break;
                        }
                    }
                }
            } else {
                // (Under a raised deck only the first layer: lower ones are out of a builder's reach.)
                let arch_depth = if rise(i) > 0 { 1 } else { 3 };
                let depth_here = if rise(i) > 0 { 1 } else { (3 - to_support).max(0).min(arch_depth) };
                for depth in 1..=depth_here {
                    for across in -2..=2 {
                        let p = at(c, across, deck - depth);
                        // Arches stop at the water.
                        if !self.reg.is_liquid(self.world.get(p)) {
                            put(p, paving);
                        }
                    }
                }
            }
        }
        // A bank lower than the deck gets a ramp of steps up to it (built solid from the ground).
        let along = if side == IVec2::Y { IVec2::new(d.x.signum(), 0) } else { IVec2::new(0, d.y.signum()) };
        if n > 0 && along != IVec2::ZERO {
            for (end, out_dir) in [(cols[0], -along), (cols[n as usize - 1], along)] {
                for k in 1..=24 {
                    let c = end + out_dir * k;
                    let Some(ground) = self.nav.surface_at(c).map(|s| s.y) else { break };
                    let step = deck - k; // top block of this step
                    if step < ground {
                        break;
                    }
                    for y in ground..=step {
                        for across in -1..=1 {
                            put(at(c, across, y), paving);
                        }
                    }
                }
            }
        }
        out
    }

    /// A tunnel along the line, deep enough under any water that it never floods: a passage three
    /// wide and three high, at least [`TUNNEL_ROOF`] solid blocks below the lowest bed it passes
    /// under, with steps down from the ground at each end (inside the drag). Returns the blocks to
    /// dig, top first, or why it can't be dug.
    pub fn tunnel_targets(&self, from: IVec2, to: IVec2) -> Result<Vec<IVec3>, &'static str> {
        let cols: Vec<IVec2> = line(from, to).into_iter().take(MAX_AREA as usize).collect();
        let n = cols.len() as i32;
        if n < 2 {
            return Err("Drag from one shore to the other");
        }
        let d = to - from;
        let side = if d.x.abs() >= d.y.abs() { IVec2::Y } else { IVec2::X };
        // Top solid block under each spot (beneath any water), across the tunnel's width.
        let top_solid = |c: IVec2| -> Option<i32> {
            let start = self.nav.surface_at(c)?.y.max(crate::world::WATER_LEVEL + 1);
            (start - 60..=start).rev().find(|&y| self.reg.is_solid(self.world.get(IVec3::new(c.x, y, c.y))))
        };
        let mut lowest = i32::MAX;
        for &c in &cols {
            for across in -1..=1 {
                lowest = lowest.min(top_solid(c + side * across).ok_or("The tunnel leaves the map")?);
            }
        }
        // The passage's floor: three high, with the roof between it and the lowest bed.
        let floor = lowest - TUNNEL_ROOF - 3 + 1;
        let (Some(s0), Some(s1)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return Err("Start and end on dry land") };
        if self.nav.is_water(from) || self.nav.is_water(to) {
            return Err("Start and end on dry land");
        }
        // Feet height at each column: steps down from each end, the floor in between.
        let feet = |i: i32| floor.max(s0.y - i).max(s1.y - (n - 1 - i));
        if (0..n).all(|i| feet(i) > floor) {
            return Err("Too short to get under the water: drag further onto land at each end");
        }
        // Wherever there's water overhead the passage is all the way down (the steps at the
        // ends are under dry land), so the full roof is between it and the river.
        if cols.iter().enumerate().any(|(i, &c)| feet(i as i32) > floor && (-1..=1).any(|a| self.nav.is_water(c + side * a))) {
            return Err("The tunnel must go fully under the water: start and end further inland");
        }
        let mut out = Vec::new();
        let mut cells = std::collections::BTreeSet::new();
        for (i, &c) in cols.iter().enumerate() {
            let f = feet(i as i32);
            for across in -1..=1 {
                let q = c + side * across;
                for y in (f..f + 3).rev() {
                    let p = IVec3::new(q.x, y, q.y);
                    let b = self.world.get(p);
                    if self.reg.is_liquid(b) {
                        return Err("The steps would reach water: drag further onto land at each end");
                    }
                    if self.reg.is_solid(b) {
                        if self.reg.get(b).hardness == 0 || self.blocks.is_player_built(b) {
                            return Err("Something built is in the way");
                        }
                        if !self.jobs.reserved.contains(&p) && cells.insert((p.x, p.y, p.z)) {
                            out.push(p);
                        }
                    }
                }
            }
        }
        // Nothing dug may open onto water (sideways or from above).
        for &p in &out {
            for dir in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y] {
                let q = p + dir;
                if self.reg.is_liquid(self.world.get(q)) {
                    return Err("The tunnel would flood here: drag further onto land at each end");
                }
            }
        }
        Ok(out)
    }

    /// Empty cells a wall along the line would fill.
    pub fn wall_targets(&self, from: IVec2, to: IVec2, height: i32) -> Vec<IVec3> {
        self.shaped_targets(from, to, height, crate::materials::Shape::Solid)
    }

    /// Empty cells a run of `shape` along the line would fill.
    pub fn shaped_targets(&self, from: IVec2, to: IVec2, height: i32, shape: crate::materials::Shape) -> Vec<IVec3> {
        let mut out = Vec::new();
        let height = height.clamp(1, 8);
        for (i, c) in line(from, to).into_iter().take(MAX_AREA as usize).enumerate() {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            for k in 0..height {
                let p = surface + IVec3::Y * k;
                if shape.fills(i as i32, k, height) && self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// A doorway along the line: two door blocks with a wall block on top, matching wall height.
    /// Columns a doorway covers: a single click makes it two wide, along the wall it sits in
    /// (the direction where the neighbouring columns are taller); a drag covers the line.
    pub fn door_columns(&self, from: IVec2, to: IVec2) -> Vec<IVec2> {
        if from != to {
            return line(from, to).into_iter().take(MAX_AREA as usize).collect();
        }
        door_pair(self.nav, from, None).to_vec()
    }

    pub fn door_targets(&self, from: IVec2, to: IVec2) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        for c in self.door_columns(from, to) {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            for (k, b) in [(0, self.blocks.door), (1, self.blocks.door), (2, self.blocks.wall)] {
                let p = surface + IVec3::Y * k;
                if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push((p, b));
                }
            }
        }
        out
    }

    /// A staircase climbing one block per column along the line, from the ground at `from` up to
    /// the top of whatever is at `to` (typically a wall), so units can walk up onto it.
    pub fn stair_targets(&self, from: IVec2, to: IVec2) -> Vec<IVec3> {
        let mut out = Vec::new();
        let (Some(start), Some(end)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return out };
        // Count blueprinted blocks at the target too, so stairs can be planned with a wall that
        // isn't built yet.
        let planned = (self.jobs.board.iter())
            .filter_map(|(_, j)| match j.data {
                WorkJob::Build(p, _) if p.x == to.x && p.z == to.y => Some(p.y + 1),
                _ => None,
            })
            .max()
            .unwrap_or(i32::MIN);
        let top = end.y.max(planned).max(start.y + 1);
        for (i, c) in line(from, to).into_iter().take(MAX_AREA as usize).enumerate() {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            let want = (start.y + i as i32 + 1).min(top);
            for y in surface.y..want {
                let p = IVec3::new(c.x, y, c.y);
                if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Player-built blocks (walls, buildings, turret mounts) in the rectangle, top first.
    pub fn deconstruct_targets(&self, min: IVec2, max: IVec2) -> Vec<IVec3> {
        let (lo, hi) = clamp_rect(min, max);
        let built = |b: BlockId| self.blocks.is_player_built(b);
        let mut out = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                // (Never a keep: its walls are built blocks too.)
                if self.in_keep(IVec2::new(x, z)) {
                    continue;
                }
                let Some(top) = self.nav.surface_at(IVec2::new(x, z)) else { continue };
                // Built blocks sit on the terrain, so they're within a few blocks of the top.
                for y in (top.y - 12..top.y).rev() {
                    let p = IVec3::new(x, y, z);
                    if built(self.world.get(p)) && !self.jobs.reserved.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
        out
    }

    /// Jobs (designations and blueprints) in the rectangle.
    pub fn jobs_in(&self, min: IVec2, max: IVec2) -> usize {
        let (lo, hi) = clamp_rect(min, max);
        (self.jobs.board.iter())
            .filter(|(_, j)| {
                let k = job_key(&j.data, self.forest);
                in_rect(IVec2::new(k.x, k.z), lo, hi)
            })
            .count()
    }
}

/// Plan with a read-only [`Planner`] (which sees the whole job board), then post the jobs it
/// returned as a new order called `label`. `before` may drop jobs first (e.g. blueprints being
/// replaced).
/// Plan jobs and post them as a new order labelled `label`; its id, if there were any jobs.
fn plan_and_post(world: &mut World, player: PlayerId, label: &str, before: impl FnOnce(&mut JobBoard<WorkJob>), plan: impl FnOnce(&Planner) -> Vec<WorkJob>) -> Option<u32> {
    let group = world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        before(&mut jobs.board);
        let forest = world.resource::<Forest>();
        let new_jobs = plan(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest,
            keep: &world.resource::<PerPlayer<Keep>>()[player],
            keeps: &world.resource::<PerPlayer<Keep>>().0,
            jobs,
            docks: &[],
        });
        let n = new_jobs.len() as u32;
        let group = (n > 0).then(|| world.resource::<PerPlayer<Orders>>()[player].peek_next());
        for j in new_jobs {
            let site = job_key(&j, forest).as_vec3() + Vec3::splat(0.5);
            jobs.board.post_in(group.unwrap_or(0), j, site);
        }
        jobs.rebuild_reserved(forest);
        group.map(|_| n)
    });
    group.map(|n| world.resource_mut::<PerPlayer<Orders>>()[player].create(label, n))
}

/// Command handler: remove every job of an order.
pub fn cancel_group(world: &mut World, player: PlayerId, group: u32) {
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        jobs.board.retain_jobs(|j| j.group != group);
        jobs.rebuild_reserved(world.resource::<Forest>());
    });
}

/// Command handler: level the rectangle to standing height `height`: dig what's above, fill
/// what's below with earth (earth is free: workers bring it from nowhere in particular).
pub fn level_area(world: &mut World, player: PlayerId, min: IVec2, max: IVec2, height: i32) {
    plan_and_post(world, player, "Level ground", |_| {}, |p| {
        let (dig, fill) = p.level_plan(min, max, height);
        let earth = p.blocks.dirt;
        dig.into_iter().map(WorkJob::Dig).chain(fill.into_iter().map(|c| WorkJob::Construct(c, earth))).collect()
    });
}

/// The columns round the edge of the rectangle `lo..=hi`, in order clockwise from `lo` (each
/// next to the one before). A single row or column is just its cells in order.
fn rim_cells(lo: IVec2, hi: IVec2) -> Vec<IVec2> {
    if lo.x == hi.x || lo.y == hi.y {
        let mut v = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                v.push(IVec2::new(x, z));
            }
        }
        return v;
    }
    let mut v = Vec::new();
    for x in lo.x..=hi.x {
        v.push(IVec2::new(x, lo.y));
    }
    for z in lo.y + 1..=hi.y {
        v.push(IVec2::new(hi.x, z));
    }
    for x in (lo.x..hi.x).rev() {
        v.push(IVec2::new(x, hi.y));
    }
    for z in (lo.y + 1..hi.y).rev() {
        v.push(IVec2::new(lo.x, z));
    }
    v
}

/// Command handler: excavate the rectangle down to `floor` (with an access ramp).
pub fn dig_area(world: &mut World, player: PlayerId, min: IVec2, max: IVec2, floor: i32) {
    // (A pit too deep for steps to its floor is refused: see `DigPlan::steps_ok`.)
    plan_and_post(world, player, "Dig", |_| {}, |p| {
        let plan = p.dig_plan(min, max, floor);
        if plan.steps_ok { plan.blocks.into_iter().map(WorkJob::Dig).collect() } else { Vec::new() }
    });
}

pub fn designate(world: &mut World, player: PlayerId, kind: DesignationKind, min: IVec2, max: IVec2) {
    let (lo, hi) = clamp_rect(min, max);
    match kind {
        DesignationKind::Chop => {
            plan_and_post(world, player, "Chop trees", |_| {}, |p| p.chop_targets(min, max).into_iter().map(WorkJob::Chop).collect());
        }
        DesignationKind::Deconstruct => {
            // The player's buildings in the area: blueprints cancelled (what was paid for and
            // not built comes back), finished ones taken down. Never a keep (it isn't one).
            let mut q = world.query::<(&crate::buildings::Building, &NetId, &crate::players::Owner)>();
            let ours: Vec<NetId> = q
                .iter(world)
                .filter(|(b, _, o)| o.0 == player && {
                    let (a, z) = b.footprint();
                    a.x <= hi.x && z.x >= lo.x && a.y <= hi.y && z.y >= lo.y
                })
                .map(|(_, id, _)| *id)
                .collect();
            for id in ours {
                crate::buildings::destroy(world, id);
            }
            plan_and_post(
                world,
                player,
                "Deconstruct",
                // Unbuilt blocks of other orders (walls, stairs) in the area are simply dropped.
                |board| board.retain(|j| !matches!(j, WorkJob::Build(b, _) | WorkJob::Construct(b, _) if in_rect(IVec2::new(b.x, b.z), lo, hi))),
                |p| p.deconstruct_targets(min, max).into_iter().map(WorkJob::Dig).collect(),
            );
        }
    }
}
pub fn cancel(world: &mut World, player: PlayerId, min: IVec2, max: IVec2) {
    let (lo, hi) = clamp_rect(min, max);
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        let forest = world.resource::<Forest>();
        jobs.board.retain(|j| {
            let k = job_key(j, forest);
            !in_rect(IVec2::new(k.x, k.z), lo, hi)
        });
        jobs.rebuild_reserved(forest);
    });
}

pub fn build_stairs(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) {
    let wall = world.resource::<Blocks>().wall;
    plan_and_post(world, player, "Stairs", |_| {}, |p| p.stair_targets(from, to).into_iter().map(|t| WorkJob::Build(t, wall)).collect());
}

/// Post dig jobs for specific blocks (e.g. taking a building down).
pub fn dig_blocks(world: &mut World, player: PlayerId, label: &str, cells: Vec<IVec3>) {
    plan_and_post(world, player, label, |_| {}, |p| cells.into_iter().filter(|c| !p.jobs.is_reserved(*c)).map(WorkJob::Dig).collect());
}

/// Drop any build/construct/dig jobs on these cells.
pub fn cancel_blocks(world: &mut World, player: PlayerId, cells: &[IVec3]) {
    let set: std::collections::BTreeSet<(i32, i32, i32)> = cells.iter().map(|p| (p.x, p.y, p.z)).collect();
    plan_and_post(
        world,
        player,
        "",
        |board| {
            board.retain(|j| match *j {
                WorkJob::Build(p, _) | WorkJob::Construct(p, _) | WorkJob::Dig(p) => !set.contains(&(p.x, p.y, p.z)),
                _ => true,
            })
        },
        |_| Vec::new(),
    );
}

pub fn build_bridge(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) {
    plan_and_post(world, player, "Bridge", |_| {}, |p| bridge_jobs(p.bridge_targets(from, to)));
}

/// A bridge's jobs: three blocks in ten come free (placed without fetching stone), so a bridge
/// costs 30% less than a wall of its size.
pub fn bridge_jobs(targets: Vec<(IVec3, BlockId)>) -> Vec<WorkJob> {
    targets.into_iter().enumerate().map(|(i, (t, b))| if matches!(i % 10, 1 | 4 | 7) { WorkJob::Construct(t, b) } else { WorkJob::Build(t, b) }).collect()
}

/// Stone a bridge of `blocks` blocks costs (see [`bridge_jobs`]).
pub fn bridge_cost(blocks: usize) -> u32 {
    (0..blocks).filter(|i| !matches!(i % 10, 1 | 4 | 7)).count() as u32 * wall_cost().1
}

pub fn build_tunnel(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) {
    let order = plan_and_post(world, player, "Tunnel", |_| {}, |p| p.tunnel_targets(from, to).unwrap_or_default().into_iter().map(WorkJob::Dig).collect());
    // A tunnel is dug from each end inward, not layer by layer across it all: the far end can
    // only be reached through it.
    if let Some(id) = order
        && let Some(o) = world.resource_mut::<PerPlayer<Orders>>()[player].list.iter_mut().find(|o| o.id == id)
    {
        o.free_layers = true;
    }
}

/// Command handler: a wooden ladder in cell `at`, fixed to the block lying `toward`, from the
/// floor up that face (`ladders::plan`). Built from the bottom up, each rung by a worker
/// standing on the ones below.
pub fn build_ladder(world: &mut World, player: PlayerId, at: IVec3, toward: IVec2) {
    plan_and_post(world, player, "Ladder", |_| {}, |p| {
        let block = crate::ladders::block_for(p.blocks, toward);
        crate::ladders::plan_for(p.nav, p.keep, p.keeps, p.world, p.reg, at, toward).map(|cells| cells.into_iter().map(|c| WorkJob::Build(c, block)).collect()).unwrap_or_default()
    });
}

pub fn build_door(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) {
    plan_and_post(world, player, "Doorway", |_| {}, |p| p.door_targets(from, to).into_iter().map(|(t, b)| WorkJob::Build(t, b)).collect());
}

pub fn build_wall(world: &mut World, player: PlayerId, from: IVec2, to: IVec2, height: i32, material: crate::materials::Material) {
    let wall = material.block(world.resource::<Blocks>());
    let label = match (height, material) {
        (1, _) => "Blocks",
        (_, crate::materials::Material::StoneWall) => "Wall",
        (_, m) => m.name(),
    };
    plan_and_post(world, player, label, |_| {}, |p| p.wall_targets(from, to, height).into_iter().map(|t| WorkJob::Build(t, wall)).collect());
}

pub fn build_shaped(world: &mut World, player: PlayerId, from: IVec2, to: IVec2, height: i32, material: crate::materials::Material, shape: crate::materials::Shape) {
    let block = material.block(world.resource::<Blocks>());
    plan_and_post(world, player, shape.name(), |_| {}, |p| p.shaped_targets(from, to, height, shape).into_iter().map(|t| WorkJob::Build(t, block)).collect());
}

/// Path search budget for a move order (nodes). A march further than this finds goes in legs (see
/// `military::Soldier::march`), so no single tick has to search the whole map on every client.
pub const MOVE_SEARCH: usize = 60_000;
/// Workers' move orders search no further than an ordinary job does.
const MAX_EXPANDED_MOVE: usize = 40_000;
/// Units within this distance of the first one in a move order share its path (each walking to
/// their own spot at the end) rather than searching their own.
const SHARE_RADIUS: f32 = 12.0;

pub fn order_move(world: &mut World, player: PlayerId, units: &[NetId], to: IVec2) {
    const OFFSETS: [IVec2; 9] = [
        IVec2::new(0, 0),
        IVec2::new(1, 0),
        IVec2::new(0, 1),
        IVec2::new(-1, 0),
        IVec2::new(0, -1),
        IVec2::new(1, 1),
        IVec2::new(-1, 1),
        IVec2::new(1, -1),
        IVec2::new(-1, -1),
    ];
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        world.resource_scope(|world, nav: Mut<Navigation>| {
            let by_id: std::collections::BTreeMap<NetId, Entity> = {
                let mut q = world.query::<(Entity, &NetId)>();
                q.iter(world).map(|(e, id)| (*id, e)).collect()
            };
            // Aim for the clicked surface's level (e.g. the top of a wall).
            let level = nav.surface_at(to).map(|s| s.y);
            let spot = |c: IVec2, fallback_y: f32| Vec3::new(c.x as f32 + 0.5, nav.surface_at(c).map_or(fallback_y, |s| s.y as f32), c.y as f32 + 0.5);
            // Who's ordered, where each stands, and where each goes.
            let ordered: Vec<(usize, Entity, Vec3, IVec2, bool)> = units
                .iter()
                .enumerate()
                .filter_map(|(i, id)| {
                    let e = *by_id.get(id)?;
                    let ent = world.get_entity(e).ok()?;
                    let pos = ent.get::<CharacterBody>()?.position;
                    Some((i, e, pos, to + OFFSETS[i % OFFSETS.len()] * (1 + i as i32 / 9), ent.contains::<Soldier>()))
                })
                .collect();
            // The first unit's path is shared by those near it; the rest search their own. All
            // the searches at once (see `Navigation::find_paths`).
            let leader = ordered.first().map(|o| o.2);
            let searches: Vec<usize> = (0..ordered.len()).filter(|&k| k == 0 || leader.is_some_and(|l| l.distance(ordered[k].2) > SHARE_RADIUS)).collect();
            let requests: Vec<crate::nav::PathRequest> = searches
                .iter()
                .map(|&k| {
                    let (_, _, pos, target, soldier) = ordered[k];
                    crate::nav::PathRequest { from: pos, goal: Goal::Near { column: target, radius: 1, level }, budget: if soldier { MOVE_SEARCH } else { MAX_EXPANDED_MOVE } }
                })
                .collect();
            let mut found_paths: std::collections::BTreeMap<usize, Option<Vec<Vec3>>> = searches.into_iter().zip(nav.find_paths(&requests)).collect();
            let shared: Option<(Vec<Vec3>, bool)> = found_paths.get(&0).map(|p| (p.clone().unwrap_or_default(), p.is_some()));
            for (k, &(_, e, pos, target, _)) in ordered.iter().enumerate() {
                let Some(mut ent) = world.get_entity_mut(e).ok() else { continue };
                let (path, found) = match found_paths.remove(&k) {
                    Some(p) => (p.clone().unwrap_or_default(), p.is_some()),
                    None => {
                        // Follow the leader's path, then on to this unit's own spot.
                        let (path, found) = shared.clone().unwrap_or_default();
                        let mut p = path;
                        if found {
                            p.push(spot(target, pos.y));
                        }
                        (p, found)
                    }
                };
                if let Some(mut soldier) = ent.get_mut::<Soldier>() {
                    // No way found within the budget (far away, or across water): march in legs.
                    if found {
                        soldier.set_path(path);
                    } else {
                        soldier.march_to(target);
                    }
                    continue;
                }
                let Some(mut w) = ent.get_mut::<Worker>() else { continue };
                if let Task::Work(id) | Task::Fetch(id) = w.task {
                    jobs.board.release(id, 0);
                }
                w.path = path;
                w.task = Task::Move;
                w.stuck = 0.0;
            }
        });
    });
}

/// Command handler: train a worker at the keep once its food is there.
pub fn train(world: &mut World, player: PlayerId) {
    if !crate::population::of(world, player).has_room() {
        log::info!("No room for another worker: build houses");
        return;
    }
    let (site, radius) = crate::storage::keep_site(world, player);
    crate::storage::request(world, player, &train_cost(), site, radius, crate::storage::DemandAction::TrainWorker);
}

/// Command handler: train a worker at the town center with this id.
pub fn train_at(world: &mut World, player: PlayerId, center: NetId) {
    let Some((site, radius)) = crate::buildings::town_center_site(world, center) else { return };
    if !crate::population::of(world, player).has_room() {
        return;
    }
    crate::storage::request(world, player, &train_cost(), site, radius, crate::storage::DemandAction::TrainAt(center.0));
}

/// A trainee's food has arrived at a town center: the worker steps out of its doorway.
pub fn spawn_trained_at(world: &mut World, player: PlayerId, center: NetId) {
    let Some(p) = crate::buildings::town_center_door(world, center) else { return spawn_trained(world, player) };
    spawn_worker(world, player, p);
    world.resource_mut::<PerPlayer<GameStats>>()[player].workers_trained += 1;
}

/// A trainee's food has arrived: the worker steps out of the keep.
pub fn spawn_trained(world: &mut World, player: PlayerId) {
    let keep = world.resource::<PerPlayer<Keep>>()[player].clone();
    let tick = world.resource::<Time>().tick;
    let a = (tick % 360) as f32 * 0.37;
    let p = keep.spawn_point(a);
    spawn_worker(world, player, p);
    world.resource_mut::<PerPlayer<GameStats>>()[player].workers_trained += 1;
}

/// Grid line between two columns (Bresenham).
pub fn line(a: IVec2, b: IVec2) -> Vec<IVec2> {
    let mut out = Vec::new();
    let d = (b - a).abs();
    let s = (b - a).signum();
    let mut err = d.x - d.y;
    let mut p = a;
    loop {
        out.push(p);
        if p == b {
            break;
        }
        let e2 = 2 * err;
        if e2 > -d.y {
            err -= d.y;
            p.x += s.x;
        }
        if e2 < d.x {
            err += d.x;
            p.y += s.y;
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Simulation
// ---------------------------------------------------------------------------------------------

/// Town centers (where they are, whose).
type CenterQuery<'w, 's> = Query<'w, 's, (&'static Position, &'static Owner), (With<crate::buildings::TownCenter>, Without<Worker>)>;

/// Standing orders, job priorities and effects, as one system parameter.
#[derive(bevy_ecs::system::SystemParam)]
pub struct WorkerContext<'w, 's> {
    orders: Res<'w, PerPlayer<WorkerOrders>>,
    priorities: Res<'w, PerPlayer<Orders>>,
    fx: ResMut<'w, Effects>,
    keeps: Res<'w, PerPlayer<crate::keep::Keep>>,
    demands: Query<'w, 's, (&'static mut Demand, &'static NetId)>,
    forges: Query<'w, 's, (&'static Building, &'static mut crate::forge::Forge, &'static NetId)>,
    /// Town centers: recalled workers shelter in the nearest one (or the keep).
    centers: CenterQuery<'w, 's>,
    /// The flow fields carriers follow home.
    carry: Res<'w, crate::nav::CarryFields>,
    /// Buildings being taken down: their blocks yield nothing when dug.
    demolish: Query<'w, 's, (&'static crate::buildings::Demolishing, &'static Building)>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn worker_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    forest: Res<Forest>,
    nav: Res<Navigation>,
    mut all_jobs: ResMut<PerPlayer<Jobs>>,
    mut all_stock: ResMut<PerPlayer<Stockpile>>,
    mut stores: StoreQuery,
    others: Query<&CharacterBody, Without<Worker>>,
    mut workers: Query<(&mut Worker, &mut CharacterBody, &mut Position, &mut Health, &NetId, &Owner)>,
    mut farms: Query<(&Building, &mut Farm)>,
    mut ctx: WorkerContext,
    mut scratch: Local<Vec<Aabb>>,
    mut dig_cache: Local<Vec<Option<(u64, DigTops)>>>,
) {
    let _profile = vs_core::profile::scope("worker_ai");
    let dt = time.fixed_dt;
    let tick = time.tick;
    // Where goods go: demands' sites, and workers (by their id: deliveries to builders).
    let mut sites: std::collections::BTreeMap<NetId, (IVec3, i32)> = ctx.demands.iter().map(|(d, id)| (*id, (d.site, d.radius))).collect();
    sites.extend(workers.iter().map(|(_, b, .., id, _)| (*id, (b.position.floor().as_ivec3(), 0))));
    // What each worker carries (to see who can take a delivery), and the goods handed over this
    // tick (to whom, what), given after everyone has moved.
    let carry_of: std::collections::BTreeMap<NetId, Option<(ResourceId, u32)>> = workers.iter().map(|(w, .., id, _)| (*id, w.carrying)).collect();
    let mut handoffs: Vec<(NetId, ResourceId, u32)> = Vec::new();
    let mut occupied: Vec<Aabb> = others.iter().map(|b| b.aabb()).collect();
    occupied.extend(workers.iter().filter(|(w, ..)| !w.sheltered).map(|(_, b, ..)| b.aabb()));
    dig_cache.resize_with(all_jobs.len(), || None);

    // Each player's workers work from that player's job board, stores and orders.
    for pi in 0..all_jobs.len() {
    let player = PlayerId(pi as u8);
    let jobs = &mut all_jobs[player];
    let stock = &mut all_stock[player];
    let orders = ctx.orders[player];
    // Everything in storage (what can actually be picked up).
    let mut stored = vs_economy::Stock::default();
    for (s, .., owner) in &stores {
        if owner.0 == player {
            for (r, _) in crate::resources::ALL {
                stored.add(r, s.items.get(r));
            }
        }
    }
    let scans = vs_core::profile::scope("workers: per-tick scans");
    // Workers currently on each order, for the per-order caps.
    let mut busy: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    // (The same pass: blocks to build per order and material, and goods on their way to
    // builders, by builder: so no worker scans the board for them.)
    let mut to_build: std::collections::BTreeMap<(u32, ResourceId), u32> = std::collections::BTreeMap::new();
    let mut brings: std::collections::BTreeMap<NetId, (JobId, u32, ResourceId, bool)> = std::collections::BTreeMap::new();
    // Orders with jobs waiting out a back-off (nobody could get to them): when one of their
    // blocks is dug or built, those close by are offered again (a way may have opened).
    let mut waiting: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for (id, j) in jobs.board.iter() {
        if j.claimed_by.is_some() {
            *busy.entry(j.group).or_default() += 1;
        }
        if j.retry_at > tick {
            waiting.insert(j.group);
        }
        match j.data {
            WorkJob::Build(_, b) => *to_build.entry((j.group, blocks.build_cost(b).0)).or_default() += 1,
            WorkJob::Bring(to, r, _) => {
                brings.insert(to, (id, j.group, r, j.claimed_by.is_some()));
            }
            _ => {}
        }
    }
    let building_with = |r: ResourceId| to_build.keys().any(|&(_, br)| br == r);
    // Workers on each order: those on one of its jobs, and those between its jobs (walking back,
    // delivering, looking for the next one) by the order they last worked for. Counting only
    // claimed jobs made an order look short for a moment every time a worker finished a job,
    // and workers from elsewhere came over while its own went off to other orders.
    let mut assigned: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    for (w, .., owner) in workers.iter() {
        if owner.0 == player && w.last_order != 0 {
            *assigned.entry(w.last_order).or_default() += 1;
        }
    }
    // Where this player's workers with nothing to do are standing (to leave a job to the nearest).
    let idle_at: Vec<Vec3> = workers.iter().filter(|(w, _, _, _, _, o)| o.0 == player && w.task == Task::Idle && !w.sheltered && w.carrying.is_none()).map(|(_, b, ..)| b.position).collect();
    // Where each worker is, by agent id (to see who is nearer to a job).
    let positions: std::collections::BTreeMap<u64, Vec3> = workers.iter().map(|(_, b, _, _, id, _)| (id.0 as u64, b.position)).collect();
    // Builders with a load for their order (order, where, what): its blocks there are theirs
    // to build, rather than for others to walk all the way from storage for.
    let loaded: Vec<(u32, Vec3, ResourceId)> = workers
        .iter()
        .filter(|(w, .., o)| o.0 == player && w.last_order != 0 && matches!(w.task, Task::Idle | Task::Work(_)))
        .filter_map(|(w, b, ..)| w.carrying.map(|(r, _)| (w.last_order, b.position, r)))
        .collect();
    // Which dig layers are open: worked out again only when jobs come or go.
    let rev = jobs.board.revision();
    let cache = &mut dig_cache[pi];
    if cache.as_ref().is_none_or(|(r, _)| *r != rev) {
        let free: std::collections::BTreeSet<u32> = ctx.priorities[player].list.iter().filter(|o| o.free_layers).map(|o| o.id).collect();
        let _p = vs_core::profile::scope("workers: dig layers");
        *cache = Some((rev, DigTops::from_board(&jobs.board, &free)));
    }
    let dig_tops = &cache.as_ref().expect("just filled").1;
    // On a big board, job searches (a scan of every job, then a path) are rationed per tick.
    // (Every few ticks, a few for each path thread: they're searched side by side.)
    let mut searches_left = SEARCHES_PER_TICK * SEARCH_EVERY_TICKS as u32 * crate::nav::path_threads() as u32;
    let keep_goal = Goal::Near { column: orders.keep_column, radius: orders.keep_radius, level: None };
    // Path searches for jobs taken and deliveries started this tick, done together after the
    // workers' turns (see `Navigation::find_paths`): who, the search, what it's for.
    let mut searches: Vec<(NetId, crate::nav::PathRequest, Then)> = Vec::new();
    // Shelter: the keep, or the nearest town center if that's closer.
    let shelter_goal = |at: Vec3| {
        let k = orders.keep_column.as_vec2();
        let mut best = (Vec2::new(at.x, at.z).distance_squared(k), keep_goal);
        for (p, o) in ctx.centers.iter() {
            if o.0 != player {
                continue;
            }
            let d = Vec2::new(at.x - p.0.x, at.z - p.0.z).length_squared();
            if d < best.0 {
                // (Its 5×5 footprint: the ring right outside is 3 columns from the middle.)
                best = (d, Goal::Near { column: IVec2::new(p.0.x.floor() as i32, p.0.z.floor() as i32), radius: 3, level: None });
            }
        }
        best.1
    };

    drop(scans);
    for (mut w, mut body, mut position, mut health, net_id, owner) in &mut workers {
        if owner.0 != player {
            continue;
        }
        let agent = net_id.0 as u64;
        let w = &mut *w;

        // --- Healing: after a while without taking damage (faster inside the keep). ---------
        w.calm = if health.hp < w.last_hp { 0.0 } else { w.calm + dt };
        if w.calm > HEAL_DELAY || w.sheltered {
            let rate = if w.sheltered { SHELTER_HEAL_RATE } else { HEAL_RATE };
            health.hp = (health.hp + rate * dt).min(health.max);
        }
        w.last_hp = health.hp;

        // --- Recall: shelter in the keep until sent back out. -------------------------------
        if orders.recall {
            if w.sheltered {
                continue;
            }
            if w.task != Task::Recall {
                abandon(w, jobs, tick);
                w.task = Task::Recall;
                w.path = nav.find_path(body.position, shelter_goal(body.position)).unwrap_or_default();
            }
        } else if w.sheltered {
            w.sheltered = false;
            w.task = Task::Idle;
            ctx.fx.poof(body.aabb().center(), [0.95, 0.92, 0.8, 1.0]);
        } else if w.task == Task::Recall {
            // Recall cancelled while they were still on the way: back to work from where they
            // stand, not into the keep first.
            w.task = Task::Idle;
            w.path.clear();
        }

        // --- Move along the current path. -------------------------------------------------
        let here = body.position;
        let mut wish = Vec2::ZERO;
        let laddered = crate::ladders::on_ladder(&world, &reg, &body);
        let afloat = crate::water::swimming(&world, &reg, &body);
        // Right over a waypoint but well above it (on the ground over a tunnel): not there, and
        // going nowhere: counts as stuck, so it plans again from where it really is.
        let mut hovering = false;
        while let Some(&wp) = w.path.first() {
            let d = Vec2::new(wp.x - here.x, wp.z - here.z);
            if d.length() < 0.3 || (w.path.len() > 1 && d.length() < 0.6) {
                if crate::ladders::reached(laddered, afloat || reg.is_liquid(world.get(wp.floor().as_ivec3())) || nav.graph.node_at(vs_core::glam::IVec2::new(wp.x.floor() as i32, wp.z.floor() as i32), wp.y.round() as i32).is_none(), here, wp) {
                    w.path.remove(0);
                    continue;
                }
                if d.length() < 0.3 && !laddered {
                    // Open air down to it (an edge of the body still on the ledge beside): step
                    // to the middle of the column and drop. Solid between (on the ground over a
                    // tunnel): going nowhere.
                    let column = IVec3::new(wp.x.floor() as i32, 0, wp.z.floor() as i32);
                    let open = (wp.y.round() as i32..here.y.floor() as i32).all(|y| !reg.is_solid(world.get(IVec3::new(column.x, y, column.z))));
                    if open {
                        wish = (d * 6.0).clamp_length_max(SPEED);
                    } else {
                        hovering = true;
                    }
                    break;
                }
            }
            wish = d.normalize_or_zero() * SPEED;
            break;
        }
        // Arrived somewhere (a move order) or waiting for work: don't stand on top of another
        // worker. (Not while working: a builder must stay where it can reach its block.)
        if wish == Vec2::ZERO && !w.sheltered && matches!(w.task, Task::Idle | Task::Move) {
            let push = safe_push(&nav, here, personal_space(net_id.0 as u64, here, &positions));
            if push.length() > 0.02 {
                wish = push.normalize() * SPEED * 0.35;
            }
        }
        // In deep water: swim slowly, floating up to the surface.
        let swimming = crate::water::swimming(&world, &reg, &body);
        if swimming {
            wish *= crate::water::SWIM_SPEED;
        }
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity += physics.gravity * dt;
        if swimming {
            crate::water::float(&mut body, dt);
        }
        let climbing = crate::ladders::climb(&world, &reg, &mut body, w.path.first().copied());
        let geo = VoxelGeometry { world: &world, registry: &reg, passable: &[blocks.door] };
        let res = {
            let _p = vs_core::profile::scope("workers: physics");
            move_and_slide(&mut body, dt, &geo, &mut scratch)
        };
        if (res.blocked[0] || res.blocked[2]) && (body.grounded || swimming) && wish != Vec2::ZERO && !climbing {
            // (Out of the water a worker hauls itself up a bank two blocks high.)
            body.velocity.y = if swimming { CLIMB_OUT_SPEED } else { JUMP_SPEED };
        }
        let moved = Vec2::new(body.position.x - here.x, body.position.z - here.z).length();
        // (Climbing counts as getting somewhere.)
        w.stuck = if hovering || (wish != Vec2::ZERO && moved < SPEED * dt * 0.25 && !climbing) { w.stuck + dt } else { 0.0 };
        position.0 = body.aabb().center();
        let pos = body.position;

        // Stuck for a while: re-plan from here toward the same goal.
        if w.stuck > 1.5 {
            w.stuck = 0.0;
            w.repaths += 1;
            let goal = task_goal(w.task, w.carrying, jobs, &forest, &stores, &sites, &blocks, player, pos);
            w.path = goal.and_then(|g| nav.find_path(pos, g)).unwrap_or_default();
            if w.repaths > 3 {
                abandon(w, jobs, tick);
            }
            continue;
        }

        // --- Over an order's worker cap (it was lowered): drop the job. --------------------
        if let Task::Work(id) | Task::Fetch(id) = w.task
            && let Some(group) = jobs.board.get(id).map(|j| j.group)
            && let Some(order) = ctx.priorities[player].get(group)
            && let n = busy.get(&group).copied().unwrap_or(0)
            // (Workers beyond an order's assigned ones aren't pulled off mid-job: they finish it,
            // then go where workers are short. Pulling them off made them drop half-done
            // deliveries over and over.)
            && order.cap.is_some_and(|cap| n > cap)
        {
            jobs.board.release(id, 0);
            *busy.entry(group).or_default() -= 1;
            w.task = Task::Idle;
            w.path.clear();
        }

        // --- Act on the task. ---------------------------------------------------------------
        let job_alive = |id: JobId, jobs: &Jobs| jobs.board.get(id).is_some_and(|j| j.claimed_by == Some(agent));
        match w.task {
            Task::Idle => {
                let _p = vs_core::profile::scope("workers: idle (job search)");
                // Standing where a block is about to be built? Step aside first, or nobody can
                // ever place it.
                let feet = pos.floor().as_ivec3();
                // Any cell the body overlaps (standing at a column's edge reaches into the next).
                let (lo, hi) = ((pos - WORKER_HALF).floor().as_ivec3(), (pos + WORKER_HALF).floor().as_ivec3());
                let in_the_way = (lo.x..=hi.x).any(|x| (lo.z..=hi.z).any(|z| (0..=1).any(|dy| jobs.is_reserved(IVec3::new(x, feet.y + dy, z)))));
                if in_the_way {
                    // (Measured from the ground it stands on, not its feet: mid-jump they're higher.)
                    let ground = nav.graph.node_under(pos).map_or(feet.y, |n| nav.graph.surface(n).y);
                    let spot = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y, IVec2::ONE, IVec2::NEG_ONE, IVec2::new(1, -1), IVec2::new(-1, 1)]
                        .into_iter()
                        .map(|d| IVec2::new(feet.x, feet.z) + d)
                        .filter_map(|c| nav.surface_at(c))
                        .find(|s| (s.y - ground).abs() <= 1 && !jobs.is_reserved(*s) && !jobs.is_reserved(*s + IVec3::Y));
                    if let Some(s) = spot {
                        start(w, Task::Move, vec![s.as_vec3() + Vec3::new(0.5, 0.0, 0.5)]);
                        continue;
                    }
                    // Boxed in (dropped into a gap in a deck, the block to fill it over its head):
                    // with no way home either, it digs itself a step out, as from any hollow.
                    if tick.is_multiple_of(30) && nav.find_path_within(pos, keep_goal, MOVE_SEARCH * 4).is_none() {
                        dig_step_out(&mut world, &reg, &blocks, &nav, pos, ctx.keeps[player].center());
                    }
                    // Boxed in (a gap left in a deck or floor, the block to fill it over its head):
                    // it climbs out onto a ledge two up, beyond a jump.
                    let ledge = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y]
                        .into_iter()
                        .map(|d| IVec2::new(feet.x, feet.z) + d)
                        .filter_map(|c| nav.surface_at(c))
                        .find(|s| s.y - ground == 2 && !jobs.is_reserved(*s) && !jobs.is_reserved(*s + IVec3::Y));
                    if let Some(s) = ledge {
                        body.position = s.as_vec3() + Vec3::new(0.5, 0.01, 0.5);
                        body.velocity = Vec3::ZERO;
                        continue;
                    }
                }
                let carrying = w.carrying;
                let last_order = w.last_order;
                // Goods on their way to it: wait for them (unless nobody comes, or its order
                // doesn't need them any more).
                if let Some(&(bid, group, r, taken)) = brings.get(net_id) {
                    let wanted = to_build.contains_key(&(group, r));
                    w.waiting += dt;
                    let given_up = w.waiting > if taken { WAIT_IN_ALL } else { WAIT_UNTAKEN };
                    if !wanted || given_up {
                        jobs.board.complete(bid);
                        w.waiting = 0.0;
                    } else if carrying.is_none() {
                        continue;
                    }
                }
                w.idle_ticks = w.idle_ticks.saturating_add(1);
                let patient = w.idle_ticks < PATIENCE_TICKS;
                let big_board = jobs.board.len() > BACKOFF_ABOVE_JOBS;
                // (Idle workers look for work together every few ticks: their path searches then
                // come in bigger batches, spread over the path threads.)
                let searched = carrying.is_none() && tick.is_multiple_of(SEARCH_EVERY_TICKS) && tick >= w.next_search && (!big_board || searches_left > 0);
                if searched && big_board {
                    searches_left -= 1;
                }
                // Carrying building material (a builder's load, or what it just dug): build with
                // it, the order it works for first.
                let with_load = carrying.filter(|&(r, _)| building_with(r)).and_then(|(r, n)| {
                    jobs.board.find_nearest_ranked(pos, tick, |j| match j.data {
                        WorkJob::Build(p, b) if blocks.build_cost(b).0 == r && blocks.build_cost(b).1 <= n && build_held(&world, &reg, &blocks, p, b) => {
                            Some(u8::from(j.group != last_order))
                        }
                        _ => None,
                    })
                });
                // A load for its order and nothing of it ready yet (the next rung waits on the one
                // below): wait for it rather than carry the load back.
                if with_load.is_none()
                    && let Some((r, _)) = carrying
                    && w.waiting < WAIT_IN_ALL
                    && to_build.contains_key(&(last_order, r))
                {
                    w.waiting += dt;
                    continue;
                }
                // Nothing to do while on a ladder: get off it (onto the ground or a ledge nearby).
                if carrying.is_none() && w.idle_ticks > (3.0 * crate::FIXED_HZ) as u32 && crate::ladders::on_ladder(&world, &reg, &body) && !body.grounded {
                    let off = nav.find_path(pos, Goal::Near { column: IVec2::new(feet.x, feet.z), radius: 3, level: None });
                    if let Some(path) = off {
                        start(w, Task::Move, path);
                        continue;
                    }
                }
                let job = if with_load.is_some() { with_load } else { match carrying {
                    // Keep gathering the same resource nearby until full, then haul: from the
                    // highest-priority order with such a block close by (not just the nearest
                    // block, or two digs side by side ignore their order in the panel).
                    Some((r, n)) if n < CARRY_CAPACITY => {
                        let near = |j: &vs_jobs::Job<WorkJob>| {
                            matches!(j.data, WorkJob::Dig(p) if blocks.dig_yield(world.get(p)).is_none_or(|(y, _)| y == r)
                                && p.as_vec3().distance(pos) < 12.0
                                && dig_tops.ready_in(&world, &reg, p, j.group))
                        };
                        // Rank by place in the panel; orders at their max are skipped, jobs outside
                        // any order come last.
                        let list = &ctx.priorities[player].list;
                        let rank = |g: u32| match list.iter().position(|o| o.id == g) {
                            Some(i) if list[i].cap.is_some_and(|cap| busy.get(&g).copied().unwrap_or(0) >= cap) => None,
                            Some(i) => Some(i),
                            None => Some(usize::MAX),
                        };
                        jobs.board.find_nearest_ranked(pos, tick, |j| if near(j) { rank(j.group) } else { None })
                    }
                    Some(_) => None,
                    // First orders still short of their reserved workers, then any order below
                    // its max, highest priority first (nearest job within it); jobs outside any
                    // order come last.
                    // Found nothing a moment ago: wait a little before scanning every job again.
                    None if !searched => None,
                    None => {
                        // Workers on the order, not counting this one (it's free to choose again).
                        let on = |o: &crate::orders::Order| assigned.get(&o.id).copied().unwrap_or(0).saturating_sub(u32::from(o.id == last_order));
                        let theirs = |j: &vs_jobs::Job<WorkJob>| match j.data {
                            WorkJob::Build(_, b) => loaded.iter().any(|&(g, at, r)| g == j.group && r == blocks.build_cost(b).0 && at.distance(j.site) < HANDOFF_DISTANCE),
                            _ => false,
                        };
                        let ready = |j: &vs_jobs::Job<WorkJob>| job_ready(&j.data, j.group, &world, &reg, stock, &stored, dig_tops, &blocks) && !theirs(j);
                        // The nearest job `accept` allows. With `costed`, one that workers already
                        // beside it would finish sooner than this one can walk there is turned down
                        // and the next nearest looked at (see `worth_sending`). Big boards skip the
                        // check: it scans the board, and with that much work everyone is wanted.
                        let haul = |site: Vec3| {
                            let d = stores.iter().filter(|(.., o)| o.0 == player).map(|(_, p, ..)| p.0.distance(site)).fold(f32::MAX, f32::min);
                            if d == f32::MAX { 0.0 } else { 2.0 * d / SPEED }
                        };
                        let pick = |accept: &dyn Fn(&vs_jobs::Job<WorkJob>) -> bool, costed: bool| -> Option<JobId> {
                            let mut declined: Vec<JobId> = Vec::new();
                            loop {
                                let id = jobs.board.find_nearest_with_id(pos, tick, |id, j| !declined.contains(&id) && accept(j))?;
                                if !costed || !patient || big_board || worth_sending(&jobs.board, id, pos, &idle_at, tick, &world, &reg, &haul) {
                                    return Some(id);
                                }
                                declined.push(id);
                                if declined.len() >= MAX_DECLINES {
                                    return None;
                                }
                            }
                        };
                        let list = &ctx.priorities[player].list;
                        let short = |o: &&crate::orders::Order| on(o) < o.reserved.min(o.cap.unwrap_or(u32::MAX));
                        let below = |o: &&crate::orders::Order| o.cap.is_none_or(|cap| on(o) < cap);
                        // Strictly by priority: moving an order up in the panel moves workers to it.
                        // (A worker counts toward the order it's on until it takes a job elsewhere,
                        // so finishing a job doesn't make its order look short to everyone else.)
                        // Workers the player reserved for an order go to it whatever the walk.
                        list.iter()
                            .filter(short)
                            .find_map(|o| pick(&|j| j.group == o.id && ready(j), false))
                            .or_else(|| list.iter().filter(below).find_map(|o| pick(&|j| j.group == o.id && ready(j), true)))
                            .or_else(|| pick(&|j| !list.iter().any(|o| o.id == j.group) && ready(j), true))
                    }
                } };
                // Nothing free: a dig block holding up its layer, claimed by a worker much
                // further away, is taken over by this nearer one (the other goes idle and finds
                // something else). Otherwise everyone waits while one walks across the map.
                let job = job.or_else(|| {
                    if carrying.is_some() || !searched || big_board {
                        return None;
                    }
                    let (id, _) = jobs
                        .board
                        .iter()
                        .filter_map(|(id, j)| match j.data {
                            WorkJob::Dig(p) if j.claimed_by.is_some_and(|a| a != agent) && dig_tops.ready_in(&world, &reg, p, j.group) => {
                                let mine = p.as_vec3().distance(pos);
                                let theirs = j.claimed_by.and_then(|a| positions.get(&a)).map_or(0.0, |q| p.as_vec3().distance(*q));
                                (mine + TAKEOVER_MARGIN < theirs).then_some((id, mine))
                            }
                            _ => None,
                        })
                        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))?;
                    jobs.board.release(id, 0);
                    Some(id)
                });
                // Found nothing: look again in a little while (on a big board, longer), staggered so
                // the idle don't all look at once.
                if job.is_none() && searched {
                    w.next_search = tick + if big_board { SEARCH_BACKOFF_TICKS } else { IDLE_BACKOFF_TICKS + agent % IDLE_BACKOFF_TICKS };
                }
                if let Some(id) = job {
                    let data = jobs.board.get(id).unwrap().data;
                    let fetch = matches!(data, WorkJob::Build(..) | WorkJob::Supply(..) | WorkJob::Bring(..)) && carrying.is_none();
                    w.waiting = 0.0;
                    let task = if fetch { Task::Fetch(id) } else { Task::Work(id) };
                    // (The path is searched with everyone else's after this loop, see below: the job is
                    // theirs meanwhile, and given back if there turns out to be no way there.)
                    match task_goal(task, carrying, jobs, &forest, &stores, &sites, &blocks, player, pos) {
                        Some(goal) => {
                            searches.push((*net_id, crate::nav::PathRequest::new(pos, goal), Then::Claim(id)));
                            let path = Vec::new();
                            jobs.board.claim(id, agent);
                            let group = jobs.board.get(id).map_or(0, |j| j.group);
                            if w.last_order != group {
                                if let Some(n) = assigned.get_mut(&w.last_order) {
                                    *n = n.saturating_sub(1);
                                }
                                *assigned.entry(group).or_default() += 1;
                                w.last_order = group;
                            }
                            *busy.entry(jobs.board.get(id).map_or(0, |j| j.group)).or_default() += 1;
                            start(w, task, path);
                            w.idle_ticks = 0;
                            w.work_left = work_time(&data, &world, &reg);
                            w.dead_ends = 0;
                        }
                        None => {
                            jobs.board.missed(id, tick, RETRY_TICKS);
                            // A failed path search is costly too: on a big board, wait a little.
                            if big_board {
                                w.next_search = tick + SEARCH_BACKOFF_TICKS;
                            }
                            // Can't get anywhere? Perhaps stuck in a hollow it dropped into (walkers
                            // drop further than they climb): with no way home either, dig a step out.
                            w.dead_ends += 1;
                            if w.dead_ends >= 3 {
                                w.dead_ends = 0;
                                if nav.find_path(pos, keep_goal).is_none() {
                                    dig_step_out(&mut world, &reg, &blocks, &nav, pos, ctx.keeps[player].center());
                                }
                            }
                        }
                    }
                } else if carrying.is_some() {
                    let path = carry_route(&ctx.carry, &nav, &stores, player, carrying, pos);
                    if path.is_none()
                        && let Some(goal) = task_goal(Task::Deliver, carrying, jobs, &forest, &stores, &sites, &blocks, player, pos)
                    {
                        searches.push((*net_id, crate::nav::PathRequest::new(pos, goal), Then::Deliver));
                    }
                    start(w, Task::Deliver, path.unwrap_or_default());
                }
            }
            Task::Move => {
                if w.path.is_empty() {
                    w.task = Task::Idle;
                }
            }
            Task::Recall => {
                if let Some((mut store, ..)) = stores.iter_mut().find(|(s, p, _, o)| o.0 == player && s.in_reach(p.0, pos))
                    && w.path.is_empty()
                {
                    // Whatever they carried goes into the store (what doesn't fit is dropped).
                    if let Some((r, n)) = w.carrying.take() {
                        store.put(r, n);
                    }
                    w.sheltered = true;
                    body.velocity = Vec3::ZERO;
                    ctx.fx.poof(body.aabb().center(), [0.95, 0.92, 0.8, 1.0]);
                } else if w.path.is_empty() {
                    w.path = nav.find_path(pos, shelter_goal(pos)).unwrap_or_default();
                }
            }
            Task::Fetch(id) => {
                if !job_alive(id, jobs) {
                    w.task = Task::Idle;
                } else if w.path.is_empty() {
                    // Walls need their whole block's worth; supply trips take what's there.
                    let (r, n, partial) = match jobs.board.get(id).map(|j| j.data) {
                        Some(WorkJob::Supply(_, r, n) | WorkJob::Bring(_, r, n)) => (r, n, true),
                        Some(WorkJob::Build(_, b)) => {
                            let (r, n) = blocks.build_cost(b);
                            (r, n, false)
                        }
                        _ => (wall_cost().0, wall_cost().1, false),
                    };
                    // Building far from here: a full load for the order's blocks of this kind.
                    let want = match jobs.board.get(id) {
                        Some(j) if matches!(j.data, WorkJob::Build(..)) && j.site.distance(pos) > HANDOFF_DISTANCE => {
                            let like = to_build.get(&(j.group, r)).copied().unwrap_or(1);
                            (n * like).clamp(n, CARRY_CAPACITY.max(n))
                        }
                        _ => n,
                    };
                    let got = stores
                        .iter_mut()
                        .filter(|(s, p, _, o)| o.0 == player && s.in_reach(p.0, pos) && s.items.get(r) >= if partial { 1 } else { n })
                        .min_by_key(|(_, _, id, _)| **id)
                        .map_or(0, |(mut s, ..)| s.take(r, want));
                    if got > 0 {
                        w.carrying = Some((r, got));
                        let goal = task_goal(Task::Work(id), w.carrying, jobs, &forest, &stores, &sites, &blocks, player, pos);
                        let path = goal.and_then(|g| nav.find_path(pos, g)).unwrap_or_default();
                        start(w, Task::Work(id), path);
                    } else {
                        abandon(w, jobs, tick);
                    }
                }
            }
            Task::Work(id) => {
                if !job_alive(id, jobs) {
                    w.task = Task::Idle;
                } else if w.path.is_empty() {
                    let job = jobs.board.get(id).unwrap();
                    let (data, site) = (job.data, job.site);
                    let d = site - body.aabb().center();
                    // (Supply trips stop at the ring around the site, further out; builders reach
                    // blueprint blocks and ladder rungs from two columns away and higher up.)
                    let over = matches!(data, WorkJob::Construct(..)) || matches!(data, WorkJob::Build(_, b) if blocks.is_ladder(b));
                    let (reach, reach_y) = if over { (REACH_OVER_XZ, REACH_OVER_Y) } else { (REACH_XZ, REACH_Y) };
                    if !matches!(data, WorkJob::Supply(..) | WorkJob::Bring(..)) && (Vec2::new(d.x, d.z).length() > reach || d.y.abs() > reach_y) {
                        abandon(w, jobs, tick);
                        continue;
                    }
                    w.work_left -= dt;
                    if w.work_left > 0.0 {
                        continue;
                    }
                    match data {
                        WorkJob::Dig(p) => {
                            let b = world.get(p);
                            if reg.get(b).solid && reg.get(b).hardness > 0 {
                                world.set(p, BlockId::AIR);
                                // (A building being taken down pays its refund itself; of other built
                                // blocks taken down, three in four give their material back.)
                                let belongs_to_demolish = ctx.demolish.iter().any(|(_, bldg)| bldg.blocks.iter().any(|(q, _)| *q == p));
                                if !belongs_to_demolish
                                    && !(blocks.is_player_built(b) && salvage_lost(p))
                                    && let Some((r, n)) = blocks.dig_yield(b)
                                {
                                    let have = w.carrying.map_or(0, |c| c.1);
                                    w.carrying = Some((r, have + n));
                                    stock.record_gathered(r, n);
                                }
                            }
                            let group = jobs.board.get(id).map_or(0, |j| j.group);
                            if waiting.contains(&group) {
                                let at = p.as_vec3() + Vec3::splat(0.5);
                                jobs.board.retry_now_where(tick, |j| j.group == group && j.site.distance_squared(at) <= UNREACHABLE_NEAR * UNREACHABLE_NEAR);
                            }
                            jobs.board.complete(id);
                            jobs.reserved.remove(&p);
                            w.task = Task::Idle;
                        }
                        WorkJob::Chop(i) => {
                            let logs = forest.trees[i].fell(&mut world, |b| blocks.is_log(b), |b| blocks.is_leaves(b));
                            jobs.board.complete(id);
                            jobs.reserved.remove(&forest.trees[i].base);
                            w.carrying = Some((WOOD, logs * 2));
                            stock.record_gathered(WOOD, logs * 2);
                            w.task = Task::Idle;
                        }
                        WorkJob::Build(p, block) => {
                            let cell = Aabb::new(p.as_vec3(), p.as_vec3() + Vec3::ONE);
                            if !replaceable(&world, &reg, &blocks, p) {
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle; // keeps the material; it gets delivered back
                            } else if reg.is_solid(block) && occupied.iter().any(|b| b.intersects(&cell)) {
                                w.work_left = 0.5; // someone is standing there; try again shortly
                                w.blocked += 0.5;
                                if w.blocked > BLOCKED_GIVE_UP {
                                    // Probably in its own way (or two builders in each other's):
                                    // give the job back and step aside.
                                    w.blocked = 0.0;
                                    abandon(w, jobs, tick);
                                }
                            } else {
                                world.set(p, block);
                                w.blocked = 0.0;
                                // Stone set into a river sinks a foundation down to the bed.
                                if blocks.stone_building().contains(&block) {
                                    let mut q = p - IVec3::Y;
                                    while q.y > p.y - 16 && reg.is_liquid(world.get(q)) && !jobs.reserved.contains(&q) {
                                        world.set(q, block);
                                        q -= IVec3::Y;
                                    }
                                }
                                // (What's left of a load stays in hand for the next block.)
                                let (r, n) = blocks.build_cost(block);
                                let left = w.carrying.filter(|c| c.0 == r).map_or(0, |c| c.1.saturating_sub(n));
                                w.carrying = (left > 0).then_some((r, left));
                                let group = jobs.board.get(id).map_or(0, |j| j.group);
                                if waiting.contains(&group) {
                                    let at = p.as_vec3() + Vec3::splat(0.5);
                                    jobs.board.retry_now_where(tick, |j| j.group == group && j.site.distance_squared(at) <= UNREACHABLE_NEAR * UNREACHABLE_NEAR);
                                }
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle;
                                // Far from storage, with more of the order to build than it carries:
                                // have the goods brought (once at a time).
                                // (Counted at the start of the tick, this one included.)
                                let need = n * to_build.get(&(group, r)).copied().unwrap_or(0).saturating_sub(1);
                                let store_d = stores.iter().filter(|(s, _, _, o)| o.0 == player && s.items.get(r) > 0).map(|(_, sp, ..)| sp.0.distance(pos)).fold(f32::MAX, f32::min);
                                let asked = brings.contains_key(net_id);
                                if group != 0 && need > left && store_d > HANDOFF_DISTANCE && store_d < f32::MAX && !asked {
                                    jobs.board.post_in(group, WorkJob::Bring(*net_id, r, (need - left).min(CARRY_CAPACITY)), pos);
                                }
                            }
                        }
                        WorkJob::Construct(p, block) => {
                            let cell = Aabb::new(p.as_vec3(), p.as_vec3() + Vec3::ONE);
                            if !replaceable(&world, &reg, &blocks, p) {
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle;
                            } else if occupied.iter().any(|b| b.intersects(&cell)) {
                                w.work_left = 0.5;
                                w.blocked += 0.5;
                                if w.blocked > BLOCKED_GIVE_UP {
                                    // Probably in its own way: give the job back and step aside.
                                    w.blocked = 0.0;
                                    abandon(w, jobs, tick);
                                }
                            } else {
                                world.set(p, block);
                                w.blocked = 0.0;
                                // (A way to the order's waiting blocks close by may have opened.)
                                let group = jobs.board.get(id).map_or(0, |j| j.group);
                                if waiting.contains(&group) {
                                    let at = p.as_vec3() + Vec3::splat(0.5);
                                    jobs.board.retry_now_where(tick, |j| j.group == group && j.site.distance_squared(at) <= UNREACHABLE_NEAR * UNREACHABLE_NEAR);
                                }
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle;
                            }
                        }
                        WorkJob::Harvest(origin) => {
                            if let Some((_, mut farm)) = farms.iter_mut().find(|(b, _)| b.origin == origin) {
                                farm.growth = 0.0;
                                farm.harvest_posted = false;
                                w.carrying = Some(harvest_yield());
                                stock.record_gathered(harvest_yield().0, harvest_yield().1);
                            }
                            jobs.board.complete(id);
                            jobs.reserved.remove(&origin);
                            w.task = Task::Idle;
                        }
                        WorkJob::Smith(origin) => {
                            // A bar into the blacksmith's store (or, if that is full, carried off).
                            if let Some((_, mut forge, fid)) = ctx.forges.iter_mut().find(|(b, ..)| b.origin == origin)
                                && forge.ore > 0
                            {
                                forge.ore -= 1;
                                let fid = *fid;
                                let kept = stores.iter_mut().find(|(_, _, n, _)| **n == fid).map_or(0, |(mut s, ..)| s.put(crate::resources::BARS, 1));
                                if kept == 0 {
                                    w.carrying = Some((crate::resources::BARS, 1));
                                }
                            }
                            jobs.board.complete(id);
                            w.task = Task::Idle;
                        }
                        WorkJob::Bring(to, r, _) => {
                            let carried = w.carrying.filter(|c| c.0 == r).map_or(0, |c| c.1);
                            let there = positions.get(&(to.0 as u64)).copied();
                            let takes = carry_of.get(&to).is_some_and(|c| c.is_none_or(|(cr, _)| cr == r));
                            match there {
                                Some(at) if takes && carried > 0 && at.distance(pos) <= HANDOFF_REACH => {
                                    handoffs.push((to, r, carried));
                                    w.carrying = None;
                                    jobs.board.complete(id);
                                    w.task = Task::Idle;
                                }
                                // It moved on: after it (a few times).
                                Some(at) if takes && carried > 0 && w.repaths < 6 => {
                                    w.repaths += 1;
                                    w.path = nav.find_path(pos, Goal::Rung { block: at.floor().as_ivec3() + IVec3::Y }).unwrap_or_default();
                                    w.work_left = 0.3;
                                }
                                // Gone, or can't be reached: the goods go back to storage.
                                _ => {
                                    jobs.board.complete(id);
                                    w.task = Task::Idle;
                                }
                            }
                        }
                        WorkJob::Supply(demand, r, n) => {
                            let carried = w.carrying.filter(|c| c.0 == r).map_or(0, |c| c.1);
                            let group = jobs.board.get(id).map_or(0, |j| j.group);
                            jobs.board.complete(id);
                            // The goods go to whichever demand at this site that still needs them is
                            // highest in the panel (a queue of recruits at the keep is filled from the
                            // top, one at a time, not a share each); one of its deliveries still to
                            // come is handed to the demand this trip was for, so each still gets all
                            // it needs.
                            let list = &ctx.priorities[player].list;
                            let rank = |g: u32| list.iter().position(|o| o.id == g).unwrap_or(usize::MAX);
                            let here = ctx.demands.iter().find(|(_, i)| **i == demand).map(|(d, _)| (d.site, d.radius, d.group));
                            let first = here.and_then(|(site, radius, _)| {
                                ctx.demands
                                    .iter()
                                    .filter(|(d, _)| d.site == site && d.radius == radius && d.needs.get(r) > 0)
                                    .min_by_key(|(d, i)| (rank(d.group), i.0))
                                    .map(|(d, i)| (*i, d.group))
                            });
                            let swap = first.and_then(|(top, _)| {
                                jobs.board.iter().find(|(_, j)| matches!(j.data, WorkJob::Supply(d, jr, _) if d == top && jr == r)).map(|(i, j)| (i, j.data))
                            });
                            if let (Some((top, top_group)), Some((.., own_group)), Some(swap)) = (first, here, swap)
                                && top != demand
                                && top_group != 0
                            {
                                let (sid, WorkJob::Supply(_, _, m)) = swap else { unreachable!() };
                                jobs.board.reassign(sid, WorkJob::Supply(demand, r, m), own_group);
                                if let Some((mut d, _)) = ctx.demands.iter_mut().find(|(_, i)| **i == top) {
                                    let given = d.needs.take(r, carried);
                                    let left = carried - given;
                                    w.carrying = (left > 0).then_some((r, left));
                                }
                                w.task = Task::Idle;
                                continue;
                            }
                            if let Some((mut d, _)) = ctx.demands.iter_mut().find(|(_, i)| **i == demand) {
                                let given = d.needs.take(r, carried);
                                let left = carried - given;
                                w.carrying = (left > 0).then_some((r, left));
                                // Brought less than this trip was for (the store ran low): post the rest.
                                let short = n.saturating_sub(given).min(d.needs.get(r));
                                if short > 0 {
                                    jobs.board.post_in(group, WorkJob::Supply(demand, r, short), site);
                                }
                            }
                            // (Demand gone: the goods stay with the worker and go back to storage.)
                            w.task = Task::Idle;
                        }
                    }
                }
            }
            Task::Deliver => {
                let Some((r, n)) = w.carrying else {
                    w.task = Task::Idle;
                    continue;
                };
                // Fill the stores in reach (lowest id first); keep what doesn't fit and look on.
                let mut left = n;
                let mut reach: Vec<_> = stores.iter_mut().filter(|(s, p, _, o)| o.0 == player && s.space_for(r) > 0 && s.in_reach(p.0, pos)).collect();
                reach.sort_by_key(|(_, _, id, _)| **id);
                for (mut s, ..) in reach {
                    left -= s.put(r, left);
                }
                if left < n {
                    w.carrying = (left > 0).then_some((r, left));
                    w.task = Task::Idle;
                } else if w.path.is_empty() && tick >= w.next_search {
                    let goal = task_goal(Task::Deliver, w.carrying, jobs, &forest, &stores, &sites, &blocks, player, pos);
                    if goal.is_none() {
                        // No room for it anywhere: drop it (it's lost) and get back to work.
                        // The HUD tells the player to build pallets.
                        w.carrying = None;
                        w.task = Task::Idle;
                        continue;
                    }
                    w.path = carry_route(&ctx.carry, &nav, &stores, player, w.carrying, pos).or_else(|| goal.and_then(|g| nav.find_path(pos, g))).unwrap_or_default();
                    if w.path.is_empty() {
                        // (A failed search costs its whole budget: not again for a while.)
                        w.next_search = tick + DELIVER_RETRY_TICKS;
                        w.stuck += 0.5; // nowhere to go; the stuck logic will eventually reset us
                        // No way to any store: perhaps stuck down a hole. With no way home
                        // either, dig a step out (as when no job can be reached).
                        w.dead_ends += 1;
                        if w.dead_ends >= 3 {
                            w.dead_ends = 0;
                            if nav.find_path(pos, keep_goal).is_none() {
                                dig_step_out(&mut world, &reg, &blocks, &nav, pos, ctx.keeps[player].center());
                            }
                        }
                    } else {
                        w.dead_ends = 0;
                    }
                }
            }
        }
    }
    // The batched path searches: paths to the jobs taken, or the jobs given back.
    if !searches.is_empty() {
        let requests: Vec<crate::nav::PathRequest> = searches.iter().map(|s| s.1).collect();
        let paths = {
            let _p = vs_core::profile::scope("workers: path batch");
            for (.., then) in &searches {
                let _count = vs_core::profile::scope(match then {
                    Then::Claim(_) => "workers: searches for a job",
                    Then::Deliver => "workers: searches to deliver",
                });
            }
            nav.find_paths(&requests)
        };
        let mut found: std::collections::BTreeMap<NetId, (Option<Vec<Vec3>>, Then, Vec3)> =
            searches.iter().zip(paths).map(|((id, r, then), p)| (*id, (p, *then, r.from))).collect();
        for (mut w, .., net_id, owner) in &mut workers {
            if owner.0 != player {
                continue;
            }
            let Some((path, then, pos)) = found.remove(net_id) else { continue };
            match (then, path) {
                (Then::Claim(_) | Then::Deliver, Some(path)) => w.path = path,
                (Then::Deliver, None) => {}
                (Then::Claim(id), None) => {
                    // The order's other jobs close by are almost surely out of reach too (across
                    // the same river, on the same island): they wait as well, rather than each
                    // costing a failed search of its own.
                    if let Some(j) = jobs.board.get(id) {
                        let (site, group) = (j.site, j.group);
                        let near: Vec<JobId> = jobs
                            .board
                            .iter()
                            .filter(|(o, k)| *o != id && k.group == group && k.claimed_by.is_none() && k.site.distance_squared(site) <= UNREACHABLE_NEAR * UNREACHABLE_NEAR)
                            .map(|(o, _)| o)
                            .collect();
                        for o in near {
                            jobs.board.missed(o, tick, RETRY_TICKS);
                        }
                    }
                    jobs.board.missed(id, tick, RETRY_TICKS);
                    w.task = Task::Idle;
                    // A failed path search is costly too: on a big board, wait a little.
                    if jobs.board.len() > BACKOFF_ABOVE_JOBS {
                        w.next_search = tick + SEARCH_BACKOFF_TICKS;
                    }
                    // Can't get anywhere? Perhaps stuck in a hollow it dropped into (walkers
                    // drop further than they climb): with no way home either, dig a step out.
                    w.dead_ends += 1;
                    if w.dead_ends >= 3 {
                        w.dead_ends = 0;
                        if nav.find_path(pos, keep_goal).is_none() {
                            dig_step_out(&mut world, &reg, &blocks, &nav, pos, ctx.keeps[player].center());
                        }
                    }
                }
            }
        }
    }
    }
    // Goods handed to builders (see `WorkJob::Bring`).
    for (to, r, n) in handoffs {
        if let Some((mut w, ..)) = workers.iter_mut().find(|(.., id, _)| **id == to) {
            let have = w.carrying.filter(|c| c.0 == r).map_or(0, |c| c.1);
            w.carrying = Some((r, have + n));
            w.waiting = 0.0;
        }
    }
}

/// A carrier's way home along its field: to the nearest store that takes what it carries, if
/// that store has room (else `None`: search for the nearest that has).
fn carry_route(carry: &crate::nav::CarryFields, nav: &Navigation, stores: &StoreQuery, player: PlayerId, carrying: Option<(ResourceId, u32)>, from: Vec3) -> Option<Vec<Vec3>> {
    let (r, _) = carrying?;
    let path = carry.route(nav, player.0, r.0, from)?;
    let end = *path.last()?;
    stores.iter().any(|(s, p, _, o)| o.0 == player && s.space_for(r) > 0 && s.in_reach(p.0, end)).then_some(path)
}

/// How close (blocks) two units standing still may get before they step apart.
pub(crate) const PERSONAL_SPACE: f32 = 0.7;

/// A unit standing still at `here` (`me`) among `crowd` (unit id, feet; in id order, so the
/// sum comes out the same everywhere): the way to step to stop standing on top of anyone, or
/// zero. Units on the very same spot part by id.
/// A personal-space push (see [`personal_space`]) only where it's safe: onto ground level with
/// the unit's, never off a ledge or into the water (a narrow deck being built over a river).
pub(crate) fn safe_push(nav: &Navigation, here: Vec3, push: Vec2) -> Vec2 {
    if push == Vec2::ZERO {
        return push;
    }
    let probe = here + Vec3::new(push.x, 0.0, push.y).normalize() * 0.7;
    let (from, to) = (nav.graph.node_under(here), IVec2::new(probe.x.floor() as i32, probe.z.floor() as i32));
    let ok = from.is_some_and(|n| {
        let s = nav.graph.surface(n);
        nav.graph.node_at(to, s.y).is_some_and(|m| !nav.graph.surface(m).water) && !s.rung
    });
    if ok { push } else { Vec2::ZERO }
}

pub(crate) fn personal_space<'a>(me: u64, here: Vec3, crowd: impl IntoIterator<Item = (&'a u64, &'a Vec3)>) -> Vec2 {
    let mut push = Vec2::ZERO;
    for (&other, &p) in crowd {
        if other == me || (p.y - here.y).abs() > 1.5 {
            continue;
        }
        let d = Vec2::new(here.x - p.x, here.z - p.z);
        let l = d.length();
        if l >= PERSONAL_SPACE {
            continue;
        }
        let away = if l > 1e-3 { d / l } else if me < other { Vec2::X } else { -Vec2::X };
        push += away * (PERSONAL_SPACE - l);
    }
    push
}

fn start(w: &mut Worker, task: Task, path: Vec<Vec3>) {
    w.task = task;
    w.path = path;
    w.stuck = 0.0;
    w.repaths = 0;
}

fn abandon(w: &mut Worker, jobs: &mut Jobs, tick: u64) {
    if let Task::Work(id) | Task::Fetch(id) = w.task {
        jobs.board.release(id, tick + RETRY_TICKS);
    }
    w.task = Task::Idle;
    w.path.clear();
    w.repaths = 0;
}

/// Highest designated dig block per column and per order, so excavations go down one layer at
/// a time.
pub(crate) struct DigTops(HashMap<IVec2, i32>, std::collections::BTreeMap<u32, i32>, std::collections::BTreeSet<u32>);

impl DigTops {
    /// `free`: orders dug without the layer rules (tunnels: dug from each end inward, wherever a
    /// worker can reach; a level passage can't trap anyone).
    fn from_board(board: &JobBoard<WorkJob>, free: &std::collections::BTreeSet<u32>) -> Self {
        let mut m: HashMap<IVec2, i32> = HashMap::new();
        let mut orders = std::collections::BTreeMap::new();
        for (_, j) in board.iter() {
            if let WorkJob::Dig(p) = j.data {
                if free.contains(&j.group) {
                    continue;
                }
                let e = m.entry(IVec2::new(p.x, p.z)).or_insert(p.y);
                *e = (*e).max(p.y);
                let o = orders.entry(j.group).or_insert(p.y);
                *o = (*o).max(p.y);
            }
        }
        Self(m, orders, free.clone())
    }

    /// A block may be dug once its order's layers more than one above it are done and nothing
    /// higher is still designated in its own or any neighbouring column (overlapping orders, and
    /// the last blocks of the layer above). Pits deepen evenly (never more than a step between
    /// neighbours), so workers never end up at the bottom of a shaft they can't climb out of, and
    /// the workers who finish early start the next layer where it's clear instead of all
    /// standing by while one finishes the last block.
    /// Can block `p` of order `group` be dug now? In order, top layer first; in an order whose
    /// layers are free (a tunnel), any block, once it's beside open space (dug out, or the
    /// ground's surface; below too: a ceiling is dug from underneath): one deep in solid rock
    /// can't be got at yet, and every worker's search for a way to it would fail at the full
    /// search budget.
    fn ready_in(&self, world: &VoxelWorld, reg: &BlockRegistry, p: IVec3, group: u32) -> bool {
        if self.2.contains(&group) {
            return [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y, IVec3::NEG_Y].iter().any(|&d| !reg.is_solid(world.get(p + d)));
        }
        self.ready(p, group)
    }

    fn ready(&self, p: IVec3, group: u32) -> bool {
        if self.2.contains(&group) {
            return true;
        }
        self.1.get(&group).is_none_or(|&top| p.y + 1 >= top)
            && (-1..=1).all(|dz| (-1..=1).all(|dx| self.0.get(&IVec2::new(p.x + dx, p.z + dz)).is_none_or(|&top| top <= p.y)))
    }
}

/// Can this job be started now? `stock` is what's spendable, `stored` what's physically in
/// storage (supply trips pick up goods demands have already claimed).
#[allow(clippy::too_many_arguments)]
/// Has block `b` something to go on at `p`? (A rung goes on the floor or on the rung below:
/// ladders go up from the bottom.)
fn build_held(world: &VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, p: IVec3, b: BlockId) -> bool {
    if blocks.is_ladder(b) {
        let below = world.get(p - IVec3::Y);
        reg.is_solid(below) || reg.is_climbable(below)
    } else {
        supported(world, reg, p)
    }
}

fn job_ready(job: &WorkJob, group: u32, world: &VoxelWorld, reg: &BlockRegistry, stock: &Stockpile, stored: &vs_economy::Stock, dig_tops: &DigTops, blocks: &Blocks) -> bool {
    match *job {
        WorkJob::Dig(p) => dig_tops.ready_in(world, reg, p, group),
        WorkJob::Chop(_) | WorkJob::Harvest(_) | WorkJob::Smith(_) => true,
        WorkJob::Construct(p, _) => supported(world, reg, p),
        WorkJob::Build(p, b) => {
            let (r, n) = blocks.build_cost(b);
            build_held(world, reg, blocks, p, b) && stock.0.get(r) >= n && stored.get(r) >= n
        }
        WorkJob::Supply(_, r, _) | WorkJob::Bring(_, r, _) => stored.get(r) > 0,
    }
}

/// Is it worth sending an idle worker at `from` to `id`, or would the workers already busy
/// right beside it finish the job sooner than the walk takes?
///
/// The cluster is the jobs in the same order within [`CLUSTER_RADIUS`] of it: `backlog` seconds
/// of work (jobs already claimed count in full), shared by the `n` workers already holding one
/// of them. Alone they clear it in `backlog / n`. A helper arrives after `travel` seconds, by
/// when they have done `n * travel` of it, and the rest is shared by `n + 1`. The helper goes
/// only if that is sooner by [`DISPATCH_MARGIN`]: a second worker crossing the map for a block
/// the first will reach in a moment is not, but joining a big dig always is. With nobody working
/// near the job there is nothing to weigh, and the worker goes. (Before that, the job goes to
/// whichever idle worker is nearest: see `idle` below.)
#[allow(clippy::too_many_arguments)]
fn worth_sending(board: &vs_jobs::JobBoard<WorkJob>, id: JobId, from: Vec3, idle: &[Vec3], tick: u64, world: &VoxelWorld, reg: &BlockRegistry, haul: &dyn Fn(Vec3) -> f32) -> bool {
    let Some(job) = board.get(id) else { return false };
    // Another worker with nothing to do who is clearly nearer gets it: whichever idle worker the
    // loop reaches first must not walk across the map for a job someone is standing beside.
    let travel = from.distance(job.site) / SPEED;
    if idle.iter().any(|p| p.distance(job.site) / SPEED + DISPATCH_MARGIN < travel) {
        return false;
    }
    // (Hauling and smithing are about trips, not about who is already standing there.)
    if !matches!(job.data, WorkJob::Dig(_) | WorkJob::Chop(_) | WorkJob::Build(..) | WorkJob::Construct(..) | WorkJob::Harvest(_)) {
        return true;
    }
    let (mut workers, mut backlog) = (0u32, 0.0f32);
    // Building a block also means fetching its material: a round trip to the nearest store, which
    // for a bridge far from the keep dwarfs the building itself (so many more workers are wanted).
    let haul_secs = if matches!(job.data, WorkJob::Build(..)) { haul(job.site) } else { 0.0 };
    for (_, other) in board.iter() {
        if other.group != job.group || other.site.distance_squared(job.site) > CLUSTER_RADIUS * CLUSTER_RADIUS {
            continue;
        }
        let held = other.claimed_by.is_some();
        // (A job set aside as unreachable isn't work anyone nearby is going to do.)
        if !held && other.retry_at > tick {
            continue;
        }
        backlog += work_time(&other.data, world, reg) + if matches!(other.data, WorkJob::Build(..)) { haul_secs } else { 0.0 };
        workers += u32::from(held);
    }
    if workers == 0 {
        return true;
    }
    let n = workers as f32;
    let alone = backlog / n;
    let helped = travel + (backlog - n * travel).max(0.0) / (n + 1.0);
    helped + DISPATCH_MARGIN < alone
}

fn work_time(job: &WorkJob, world: &VoxelWorld, reg: &BlockRegistry) -> f32 {
    match *job {
        WorkJob::Dig(p) => 0.3 + 0.3 * reg.get(world.get(p)).hardness as f32,
        // (Felling a tree: a third longer than harvesting a farm.)
        WorkJob::Chop(_) => 4.0,
        WorkJob::Harvest(_) => 3.0,
        WorkJob::Build(..) | WorkJob::Construct(..) => 1.0,
        WorkJob::Supply(..) | WorkJob::Bring(..) => 0.3,
        WorkJob::Smith(_) => crate::forge::FORGE_SECS,
    }
}

type StoreQuery<'w, 's> = Query<'w, 's, (&'static mut Store, &'static Position, &'static NetId, &'static Owner), Without<Worker>>;

/// Where a worker should walk for `task`.
#[allow(clippy::too_many_arguments)]
fn task_goal(
    task: Task,
    carrying: Option<(ResourceId, u32)>,
    jobs: &Jobs,
    forest: &Forest,
    stores: &StoreQuery,
    sites: &std::collections::BTreeMap<NetId, (IVec3, i32)>,
    blocks: &Blocks,
    player: PlayerId,
    from: Vec3,
) -> Option<Goal> {
    // The player's nearest store that passes `ok` (ties: lowest id).
    let nearest = |ok: &dyn Fn(&Store) -> bool| {
        stores
            .iter()
            .filter(|(s, .., o)| o.0 == player && ok(s))
            .min_by(|a, b| a.1.0.distance_squared(from).total_cmp(&b.1.0.distance_squared(from)).then(a.2.cmp(b.2)))
            .map(|(s, p, ..)| Goal::Near { column: IVec2::new(p.0.x.floor() as i32, p.0.z.floor() as i32), radius: s.path_radius(), level: None })
    };
    match task {
        Task::Idle | Task::Move | Task::Recall => None,
        Task::Deliver => {
            let r = carrying?.0;
            nearest(&|s| s.space_for(r) > 0)
        }
        Task::Fetch(id) => match jobs.board.get(id)?.data {
            WorkJob::Supply(_, r, _) | WorkJob::Bring(_, r, _) => nearest(&|s| s.items.get(r) > 0),
            WorkJob::Build(_, b) => {
                let (r, n) = blocks.build_cost(b);
                nearest(&|s| s.items.get(r) >= n)
            }
            _ => {
                let (r, n) = wall_cost();
                nearest(&|s| s.items.get(r) >= n)
            }
        },
        Task::Work(id) => work_goal(&jobs.board.get(id)?.data, forest, sites, blocks),
    }
}

/// Of built blocks taken down (walls, stairs: not a building, which refunds by its cost), one in
/// four gives nothing back: three quarters of their worth returns, as for buildings destroyed.
/// Which ones by a hash of the cell, the same on every machine.
fn salvage_lost(p: IVec3) -> bool {
    let h = (p.x as u32).wrapping_mul(73_856_093) ^ (p.y as u32).wrapping_mul(19_349_663) ^ (p.z as u32).wrapping_mul(83_492_791);
    (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995) >> 30 == 0
}

/// What a worker's batched path search was for (see `worker_ai`).
#[derive(Debug, Clone, Copy)]
enum Then {
    /// Walking to a job it has taken (given back if there's no way).
    Claim(JobId),
    /// Carrying its load to storage.
    Deliver,
}

/// Where a worker stands to do a job.
fn work_goal(job: &WorkJob, forest: &Forest, sites: &std::collections::BTreeMap<NetId, (IVec3, i32)>, blocks: &Blocks) -> Option<Goal> {
    match *job {
        WorkJob::Dig(p) => Some(Goal::Reach { block: p, beside: false }),
        WorkJob::Chop(i) => Some(Goal::Reach { block: forest.trees[i].base, beside: true }),
        // (From the ground nearby, or standing on the rungs below.)
        WorkJob::Build(p, b) if blocks.is_ladder(b) => Some(Goal::Rung { block: p }),
        WorkJob::Build(p, _) => Some(Goal::Reach { block: p, beside: true }),
        WorkJob::Construct(p, _) => Some(Goal::ReachOver { block: p }),
        // Stand on the crop beds.
        WorkJob::Harvest(origin) => Some(Goal::Reach { block: origin + IVec3::new(1, 0, 1), beside: false }),
        // At the anvil.
        WorkJob::Smith(origin) => Some(Goal::Reach { block: crate::forge::anvil(origin), beside: false }),
        WorkJob::Supply(d, ..) => sites.get(&d).map(|&(site, radius)| Goal::Near { column: IVec2::new(site.x, site.z), radius, level: None }),
        // Up to the builder (onto its ladder below it, if it's on one).
        WorkJob::Bring(to, ..) => sites.get(&to).map(|&(feet, _)| Goal::Rung { block: feet + IVec3::Y }),
    }
}

/// A worker standing idle although there's work it could get to (development aid: see
/// [`stalled_workers`]).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Stall {
    pub worker: u32,
    pub player: u8,
    pub at: [f32; 3],
    pub idle_seconds: f32,
    /// Jobs it could start now (ready, free, in an order with room for it).
    pub ready_jobs: usize,
    /// Of the nearest of those, the ones it can walk to: (job id, what, where).
    pub reachable: Vec<(u32, String, [i32; 3])>,
    /// Free jobs it isn't taking, by why not ("dig layer above unfinished", "no material",
    /// "waiting to retry", "order at its max", "nowhere to stand"), with counts.
    pub held_back: std::collections::BTreeMap<String, usize>,
}

/// Workers that have stood idle at least `min_idle` ticks while there are free jobs, with what
/// they could start and walk to (`reachable`: that should never be non-empty) and why the rest
/// aren't being taken. For tests and the state capture.
pub fn stalled_workers(world: &mut World, min_idle: u32) -> Vec<Stall> {
    let tick = world.resource::<Time>().tick;
    let mut q = world.query::<(&Worker, &CharacterBody, &NetId, &Owner)>();
    let idle: Vec<(u32, PlayerId, Vec3, u32, u32)> = q
        .iter(world)
        .filter(|(w, ..)| w.task == Task::Idle && w.carrying.is_none() && !w.sheltered && w.idle_ticks >= min_idle)
        .map(|(w, b, id, o)| (id.0, o.0, b.position, w.idle_ticks, w.last_order))
        .collect();
    if idle.is_empty() {
        return Vec::new();
    }
    let mut stores = world.query::<(&Store, &Owner)>();
    let mut busy: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    for (w, ..) in q.iter(world) {
        if w.last_order != 0 && w.task != Task::Idle {
            *busy.entry(w.last_order).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for (wid, player, pos, idle_ticks, _) in idle {
        if world.resource::<PerPlayer<WorkerOrders>>()[player].recall {
            continue;
        }
        let mut stored = vs_economy::Stock::default();
        for (s, o) in stores.iter(world) {
            if o.0 == player {
                for (r, _) in crate::resources::ALL {
                    stored.add(r, s.items.get(r));
                }
            }
        }
        let orders = &world.resource::<PerPlayer<Orders>>()[player];
        let free: std::collections::BTreeSet<u32> = orders.list.iter().filter(|o| o.free_layers).map(|o| o.id).collect();
        let jobs = &world.resource::<PerPlayer<Jobs>>()[player];
        let tops = DigTops::from_board(&jobs.board, &free);
        let (vw, reg, blocks, forest, nav) = (world.resource::<VoxelWorld>(), world.resource::<BlockRegistry>(), world.resource::<Blocks>(), world.resource::<Forest>(), world.resource::<Navigation>());
        let stock = &world.resource::<PerPlayer<Stockpile>>()[player];
        let room = |g: u32| orders.get(g).is_none_or(|o| o.cap.is_none_or(|c| busy.get(&g).copied().unwrap_or(0) < c));
        // Every free job: ready, or why not.
        let mut held_back: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        let mut ready: Vec<(f32, JobId, WorkJob)> = Vec::new();
        for (id, j) in jobs.board.iter().filter(|(_, j)| j.claimed_by.is_none() && !matches!(j.data, WorkJob::Supply(..) | WorkJob::Bring(..))) {
            let why = if j.retry_at > tick {
                Some("waiting to retry (unreachable before)")
            } else if !room(j.group) {
                Some("order at its max")
            } else if job_ready(&j.data, j.group, vw, reg, stock, &stored, &tops, blocks) {
                None
            } else if matches!(j.data, WorkJob::Dig(_)) {
                Some("dig layer above unfinished")
            } else {
                Some("no material (or nothing to build on)")
            };
            match why {
                Some(w) => *held_back.entry(w.to_string()).or_default() += 1,
                None => ready.push((j.site.distance(pos), id, j.data)),
            }
        }
        if ready.is_empty() && held_back.is_empty() {
            continue;
        }
        ready.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let sites = std::collections::BTreeMap::new();
        let reachable: Vec<(u32, String, [i32; 3])> = ready
            .iter()
            .take(8)
            .filter(|(_, _, job)| work_goal(job, forest, &sites, blocks).is_some_and(|g| nav.find_path(pos, g).is_some()))
            .map(|(_, id, job)| (id.0, format!("{job:?}"), job_key(job, forest).to_array()))
            .collect();
        let unreachable = ready.len().min(8) - reachable.len();
        if unreachable > 0 {
            *held_back.entry("nowhere to stand within reach (of the nearest 8 ready)".into()).or_default() += unreachable;
        }
        out.push(Stall { worker: wid, player: player.0, at: pos.to_array(), idle_seconds: idle_ticks as f32 / crate::FIXED_HZ, ready_jobs: ready.len(), reachable, held_back });
    }
    out
}

/// Development aid: everything needed to work out why workers stand around: every worker
/// (task, path, load, counters), every job (who has it, whether it's ready), the orders, and
/// the stalls found ([`stalled_workers`]). The "Capture state" button saves this.
pub fn debug_state(world: &mut World) -> serde_json::Value {
    let tick = world.resource::<Time>().tick;
    let stalls = stalled_workers(world, (5.0 * crate::FIXED_HZ) as u32);
    let mut q = world.query::<(&Worker, &CharacterBody, &NetId, &Owner)>();
    let mut workers: Vec<serde_json::Value> = q
        .iter(world)
        .map(|(w, b, id, o)| {
            serde_json::json!({
                "id": id.0, "player": o.0.0, "at": [b.position.x, b.position.y, b.position.z],
                "task": format!("{:?}", w.task), "carrying": w.carrying.map(|(r, n)| format!("{n} {}", crate::resources::name(r))),
                "path_len": w.path.len(), "path_end": w.path.last().map(|p| [p.x, p.y, p.z]),
                "stuck": w.stuck, "repaths": w.repaths, "dead_ends": w.dead_ends, "blocked": w.blocked,
                "idle_ticks": w.idle_ticks, "next_search_in": w.next_search.saturating_sub(tick), "last_order": w.last_order,
                "sheltered": w.sheltered, "work_left": w.work_left,
            })
        })
        .collect();
    workers.sort_by_key(|w| w["id"].as_u64());
    let players = world.resource::<PerPlayer<Jobs>>().len();
    let mut per_player = Vec::new();
    for p in 0..players {
        let player = PlayerId(p as u8);
        let orders = &world.resource::<PerPlayer<Orders>>()[player];
        let jobs = &world.resource::<PerPlayer<Jobs>>()[player];
        let forest = world.resource::<Forest>();
        let list: Vec<serde_json::Value> = orders.list.iter().map(|o| serde_json::json!({"id": o.id, "label": o.label, "reserved": o.reserved, "cap": o.cap, "total": o.total, "free_layers": o.free_layers})).collect();
        let board: Vec<serde_json::Value> = jobs
            .board
            .iter()
            .map(|(id, j)| serde_json::json!({"id": id.0, "group": j.group, "job": format!("{:?}", j.data), "at": job_key(&j.data, forest).to_array(), "claimed_by": j.claimed_by, "retry_in": j.retry_at.saturating_sub(tick)}))
            .collect();
        let stock: Vec<(String, u32)> = crate::resources::ALL.iter().map(|(r, n)| (n.to_string(), world.resource::<PerPlayer<Stockpile>>()[player].0.get(*r))).collect();
        per_player.push(serde_json::json!({"player": p, "recall": world.resource::<PerPlayer<WorkerOrders>>()[player].recall, "stock": stock, "orders": list, "jobs": board}));
    }
    serde_json::json!({
        "version": crate::save::VERSION.to_string(), "tick": tick,
        "stalls": stalls, "workers": workers, "players": per_player,
    })
}

/// Drop jobs whose target changed under them (e.g. an enemy broke the block first).
#[allow(clippy::too_many_arguments)]
fn validate_jobs(
    time: Res<Time>,
    world: Res<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    forest: Res<Forest>,
    mut all_jobs: ResMut<PerPlayer<Jobs>>,
    farms: Query<&Building, With<Farm>>,
    demands: Query<&NetId, With<Demand>>,
    forges: Query<(&Building, &crate::forge::Forge)>,
) {
    let _profile = vs_core::profile::scope("validate_jobs");
    if !time.tick.is_multiple_of(15) {
        return;
    }
    for (_, jobs) in all_jobs.iter_mut() {
    let stale: Vec<JobId> = jobs
        .board
        .iter()
        .filter(|(_, j)| match j.data {
            WorkJob::Dig(p) => {
                let d = reg.get(world.get(p));
                !(d.solid && d.hardness > 0)
            }
            WorkJob::Chop(i) => !forest.trees[i].standing(&world, |b| blocks.is_log(b)),
            WorkJob::Build(p, _) | WorkJob::Construct(p, _) => !replaceable(&world, &reg, &blocks, p),
            WorkJob::Harvest(origin) => !farms.iter().any(|b| b.origin == origin && b.complete),
            WorkJob::Smith(origin) => !forges.iter().any(|(b, f)| b.origin == origin && b.complete && f.assigned > 0),
            WorkJob::Supply(d, ..) => !demands.iter().any(|id| *id == d),
            // (The builder sees to its own deliveries: see `worker_ai`.)
            WorkJob::Bring(..) => false,
        })
        .map(|(id, _)| id)
        .collect();
    // Only the dropped jobs' cells stop being reserved, and only if no other job is on the same
    // cell (rebuilding the whole set is costly with tens of thousands of jobs).
    if stale.is_empty() {
        continue;
    }
    let mut freed = HashSet::new();
    for id in stale {
        if let Some(j) = jobs.board.complete(id) {
            freed.insert(job_key(&j.data, &forest));
        }
    }
    let still: HashSet<IVec3> = jobs.board.iter().map(|(_, j)| job_key(&j.data, &forest)).filter(|k| freed.contains(k)).collect();
    for k in freed.difference(&still) {
        jobs.reserved.remove(k);
    }
    }
}

fn worker_deaths(
    mut commands: Commands,
    mut jobs: ResMut<PerPlayer<Jobs>>,
    mut stats: ResMut<PerPlayer<GameStats>>,
    q: Query<(Entity, &Health, &NetId, &Owner), With<Worker>>,
) {
    for (e, h, id, owner) in &q {
        if h.dead() {
            jobs[owner.0].board.release_all(id.0 as u64);
            stats[owner.0].workers_lost += 1;
            commands.entity(e).despawn();
        }
    }
}
/// A worker stuck in a hollow it can't climb out of (no way home) digs a step toward the keep:
/// it clears the two cells above the ground of the neighbouring column that's too high, so
/// that column becomes one step up. Each step leads to the next.
fn dig_step_out(world: &mut VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, nav: &Navigation, pos: Vec3, keep: Vec3) {
    let feet = pos.floor().as_ivec3();
    let here = IVec2::new(feet.x, feet.z);
    let to_keep = Vec2::new(keep.x - pos.x, keep.z - pos.z);
    let mut dirs = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y];
    // Toward the keep first (ties in a fixed order).
    dirs.sort_by(|a, b| to_keep.dot(b.as_vec2()).total_cmp(&to_keep.dot(a.as_vec2())));
    for d in dirs {
        let c = here + d;
        let Some(top) = nav.surface_at(c).map(|s| s.y) else { continue };
        if top <= feet.y + 1 {
            continue; // already walkable that way
        }
        let cells = [IVec3::new(c.x, feet.y + 1, c.y), IVec3::new(c.x, feet.y + 2, c.y)];
        // (Never opening onto water: a step out of a tunnel under a river must not flood it.)
        let diggable = |p: IVec3| {
            let b = world.get(p);
            let def = reg.get(b);
            let wet = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y].iter().any(|&d| reg.is_liquid(world.get(p + d)));
            (!def.solid || (def.hardness > 0 && !blocks.is_player_built(b))) && !wet
        };
        if cells.iter().all(|&p| diggable(p)) {
            for p in cells {
                if reg.is_solid(world.get(p)) {
                    world.set(p, BlockId::AIR);
                }
            }
            return;
        }
    }
}

/// The two columns of a doorway clicked at `at`: along `axis` if given (the player rotated it),
/// otherwise along the wall it sits in (the direction where the neighbouring columns are
/// taller), extending away from the wall's end.
pub fn door_pair(nav: &Navigation, at: IVec2, axis: Option<IVec2>) -> [IVec2; 2] {
    let h = |c: IVec2| nav.surface_at(c).map_or(i32::MIN, |s| s.y);
    let here = h(at);
    let taller = |c: IVec2| h(c) > here + 1;
    let axis = axis.unwrap_or(if taller(at + IVec2::X) || taller(at - IVec2::X) { IVec2::X } else { IVec2::Y });
    let second = if taller(at + axis) { at - axis } else { at + axis };
    [at, second]
}

#[cfg(test)]
mod tests {
    use super::*;
    use vs_jobs::JobBoard;

    /// Four-second chop jobs at the given x positions (all in one order), the first `held` of
    /// them already claimed by a worker each.
    fn board(xs: &[f32], held: usize) -> (JobBoard<WorkJob>, Vec<JobId>) {
        let mut b = JobBoard::default();
        let ids: Vec<JobId> = xs.iter().enumerate().map(|(i, x)| b.post_in(1, WorkJob::Chop(i), Vec3::new(*x, 0.0, 0.0))).collect();
        for (i, id) in ids.iter().take(held).enumerate() {
            b.claim(*id, 100 + i as u64);
        }
        (b, ids)
    }

    fn worth(b: &JobBoard<WorkJob>, id: JobId, from_x: f32, idle: &[Vec3]) -> bool {
        worth_sending(b, id, Vec3::new(from_x, 0.0, 0.0), idle, 0, &VoxelWorld::new(), &BlockRegistry::new(), &|_| 0.0)
    }

    #[test]
    fn nobody_is_sent_across_the_map_for_a_job_a_busy_neighbour_reaches_in_a_moment() {
        // One worker chopping at x=0 (4 s), a second tree six blocks on. A worker 40 blocks away
        // would need over 8 s to get there: the first is done long before.
        let (b, ids) = board(&[0.0, 6.0], 1);
        assert!(!worth(&b, ids[1], 40.0, &[]), "far away: leave it to the worker beside it");
        // Standing right there, helping is quicker than waiting.
        assert!(worth(&b, ids[1], 6.0, &[]), "beside the job: take it");
    }

    #[test]
    fn a_worker_a_short_walk_away_joins_in_when_that_saves_time() {
        // Two workers chopping (6 s of work between them left to share with a third) and a
        // third tree: a worker 8 blocks away (2 s of walking) is worth sending.
        let (b, ids) = board(&[0.0, 1.0, 4.0, 5.0], 2);
        assert!(worth(&b, ids[2], 12.0, &[]));
        assert!(!worth(&b, ids[2], 200.0, &[]), "but not from the other side of the map");
    }

    #[test]
    fn a_big_job_draws_in_workers_from_far_away() {
        // Forty trees in a clump with one worker on them: 120 s of work for one, so even a
        // 30-block walk (7 s) halves the time left.
        let xs: Vec<f32> = (0..40).map(|i| (i % 8) as f32).collect();
        let (b, ids) = board(&xs, 1);
        assert!(worth(&b, ids[10], 40.0, &[]));
    }

    #[test]
    fn with_nobody_working_near_a_job_there_is_nothing_to_weigh() {
        let (b, ids) = board(&[0.0, 100.0], 1);
        // The job at x=100 has no worker within the cluster radius: go, however far.
        assert!(worth(&b, ids[1], 500.0, &[]));
    }

    #[test]
    fn a_clearly_nearer_idle_worker_gets_the_job() {
        let (b, ids) = board(&[50.0], 0);
        let near = Vec3::new(48.0, 0.0, 0.0);
        assert!(!worth(&b, ids[0], 0.0, &[near]), "someone is standing beside it");
        assert!(worth(&b, ids[0], 48.0, &[near, Vec3::new(0.0, 0.0, 0.0)]), "the nearest one goes");
        // About as near as each other: no reason to hold anyone back.
        assert!(worth(&b, ids[0], 40.0, &[Vec3::new(40.5, 0.0, 0.0)]));
    }

    #[test]
    fn hauling_is_not_weighed_against_workers_beside_it_but_still_goes_to_the_nearest_idle_one() {
        let mut b = JobBoard::default();
        let id = b.post_in(1, WorkJob::Supply(NetId(1), crate::resources::WOOD, 5), Vec3::ZERO);
        // A busy worker right at the store makes no difference to a haul...
        b.post_in(1, WorkJob::Chop(0), Vec3::ZERO);
        let chop = b.iter().map(|(i, _)| i).nth(1).unwrap();
        b.claim(chop, 7);
        assert!(worth(&b, id, 300.0, &[]));
        // ...but an idle worker standing there gets it.
        assert!(!worth(&b, id, 300.0, &[Vec3::ZERO]));
    }
}
