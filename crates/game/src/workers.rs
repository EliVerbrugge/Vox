//! Workers and their jobs: digging, felling trees, hauling to drop-offs, building blueprints.
//!
//! Player designations become jobs on a [`JobBoard`]. Idle workers claim the nearest job they
//! can do, walk there (A*), work, and haul what they gathered to the nearest drop-off that
//! accepts it. Building fetches material from a drop-off first.

use std::collections::HashSet;

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_core::{Aabb, App, Plugin, Position, Time};
use vs_economy::{Cost, ResourceId};
use vs_jobs::{JobBoard, JobId};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::commands::DesignationKind;
use crate::keep::{DropOff, Keep};
use crate::nav::{Goal, Navigation};
use crate::buildings::{Building, Farm, harvest_yield};
use crate::resources::{FOOD, STONE, Stockpile, WOOD};
use crate::world::{Blocks, Forest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

/// The job board plus the set of voxels already designated (so designations don't duplicate).
#[derive(Resource, Default)]
pub struct Jobs {
    pub board: JobBoard<WorkJob>,
    /// Lookup only (never iterated), so a HashSet doesn't affect determinism.
    reserved: HashSet<IVec3>,
}

impl Jobs {
    fn rebuild_reserved(&mut self, forest: &Forest) {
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
    }
}

/// A block can be placed if something solid is below it or beside it (so roofs can be built
/// out from their posts).
fn supported(world: &VoxelWorld, reg: &BlockRegistry, p: IVec3) -> bool {
    [IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z].iter().any(|&d| reg.is_solid(world.get(p + d)))
}

/// Post construction jobs for a building blueprint.
pub fn post_construction(world: &mut World, blocks: &[(IVec3, BlockId)]) {
    world.resource_scope(|world, mut jobs: Mut<Jobs>| {
        for &(p, b) in blocks {
            jobs.board.post(WorkJob::Construct(p, b), p.as_vec3() + Vec3::splat(0.5));
        }
        jobs.rebuild_reserved(world.resource::<Forest>());
    });
}

/// Post a harvest job for the farm at `origin`.
pub fn post_harvest(jobs: &mut Jobs, origin: IVec3, site: Vec3) {
    if jobs.reserved.insert(origin) {
        jobs.board.post(WorkJob::Harvest(origin), site);
    }
}

/// Run `f` with a read-only [`Planner`] over the current world.
pub fn with_planner<R>(world: &mut World, f: impl FnOnce(&Planner) -> R) -> R {
    world.resource_scope(|world, jobs: Mut<Jobs>| {
        f(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest: world.resource::<Forest>(),
            keep: world.resource::<Keep>(),
            jobs: &jobs,
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Task {
    Idle,
    /// Walking to a player-ordered spot.
    Move,
    Work(JobId),
    /// Getting building material for a job from a drop-off.
    Fetch(JobId),
    Deliver,
}

#[derive(Component, Debug)]
pub struct Worker {
    pub task: Task,
    pub carrying: Option<(ResourceId, u32)>,
    path: Vec<Vec3>,
    work_left: f32,
    stuck: f32,
    repaths: u32,
}

impl Worker {
    fn new() -> Self {
        Self { task: Task::Idle, carrying: None, path: Vec::new(), work_left: 0.0, stuck: 0.0, repaths: 0 }
    }

    pub fn has_path(&self) -> bool {
        !self.path.is_empty()
    }
}

pub const CARRY_CAPACITY: u32 = 5;
const SPEED: f32 = 4.2;
const JUMP_SPEED: f32 = 8.5;
const REACH_XZ: f32 = 2.4;
const REACH_Y: f32 = 3.4;
pub const WORKER_HP: f32 = 10.0;
pub const WORKER_HALF: Vec3 = Vec3::new(0.3, 0.6, 0.3);
const START_WORKERS: usize = 6;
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
        app.world.init_resource::<Jobs>();
        app.world.init_resource::<PhysicsConfig>();
        let keep = app.world.resource::<Keep>().clone();
        for i in 0..START_WORKERS {
            let a = i as f32 / START_WORKERS as f32 * std::f32::consts::TAU;
            let p = keep.base.as_vec3() + Vec3::new(0.5 + a.cos() * 3.5, 0.0, 0.5 + a.sin() * 3.5);
            spawn_worker(&mut app.world, p);
        }
        app.fixed.add_systems(worker_ai.in_set(SimSet::Act));
        app.fixed.add_systems((validate_jobs, worker_deaths).in_set(SimSet::Cleanup));
    }
}

fn spawn_worker(world: &mut World, near: Vec3) {
    let ground = world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
    let pos = Vec3::new(near.x, ground + 0.05, near.z);
    world.spawn((Worker::new(), CharacterBody::new(pos, WORKER_HALF), Position(pos), Health::new(WORKER_HP)));
}

// ---------------------------------------------------------------------------------------------
// Command handlers (called from `commands::apply_commands`)
// ---------------------------------------------------------------------------------------------

/// Largest side of a designation rectangle or wall line, in blocks.
pub const MAX_AREA: i32 = 64;

pub fn clamp_rect(min: IVec2, max: IVec2) -> (IVec2, IVec2) {
    let (lo, hi) = (min.min(max), min.max(max));
    (lo, hi.min(lo + IVec2::splat(MAX_AREA - 1)))
}

fn in_rect(c: IVec2, lo: IVec2, hi: IVec2) -> bool {
    c.cmpge(lo).all() && c.cmple(hi).all()
}

/// Most blocks one dig order may designate.
pub const MAX_DIG_BLOCKS: usize = 6000;

/// The result of planning an excavation.
#[derive(Debug, Clone)]
pub struct DigPlan {
    /// Blocks to remove.
    pub blocks: Vec<IVec3>,
    /// Per column, the height the ground will end up at (the ramp's steps differ from `floor`).
    pub floors: Vec<(IVec2, i32)>,
    pub floor: i32,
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
    pub jobs: &'a Jobs,
}

impl Planner<'_> {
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
        let len = if along.x != 0 { size.x } else { size.y };
        if let Some(outside) = self.nav.surface_at(start + outward).map(|s| s.y)
            && outside - floor > 1
        {
            for i in 0..len {
                let c = start + along * i;
                let step = (outside - 1 - i).max(floor);
                if let Some(f) = floors.iter_mut().find(|(col, _)| *col == c) {
                    f.1 = step;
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
                let diggable = def.solid && def.hardness > 0 && b != self.blocks.log && !self.blocks.is_player_built(b);
                if diggable && !self.jobs.reserved.contains(&p) {
                    blocks.push(p);
                }
            }
            if blocks.len() >= MAX_DIG_BLOCKS {
                blocks.truncate(MAX_DIG_BLOCKS);
                break;
            }
        }
        DigPlan { blocks, floors, floor }
    }

    /// Standing trees whose trunk is in the rectangle.
    pub fn chop_targets(&self, min: IVec2, max: IVec2) -> Vec<usize> {
        let (lo, hi) = clamp_rect(min, max);
        (self.forest.trees.iter().enumerate())
            .filter(|(_, t)| {
                in_rect(IVec2::new(t.base.x, t.base.z), lo, hi)
                    && t.standing(self.world, self.blocks.log)
                    && !self.jobs.reserved.contains(&t.base)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Empty cells a wall along the line would fill.
    pub fn wall_targets(&self, from: IVec2, to: IVec2, height: i32) -> Vec<IVec3> {
        let mut out = Vec::new();
        for c in line(from, to).into_iter().take(MAX_AREA as usize) {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            let center = surface.as_vec3() + Vec3::splat(0.5);
            if self.keep.distance_xz(center) < 0.5 || self.nav.is_water(c) {
                continue;
            }
            for k in 0..height.clamp(1, 8) {
                let p = surface + IVec3::Y * k;
                if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push(p);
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
            let center = surface.as_vec3() + Vec3::splat(0.5);
            if self.keep.distance_xz(center) < 0.5 || self.nav.is_water(c) {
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
/// returned. `before` may drop jobs first (e.g. blueprints being replaced).
fn plan_and_post(world: &mut World, before: impl FnOnce(&mut JobBoard<WorkJob>), plan: impl FnOnce(&Planner) -> Vec<WorkJob>) {
    world.resource_scope(|world, mut jobs: Mut<Jobs>| {
        before(&mut jobs.board);
        let forest = world.resource::<Forest>();
        let new_jobs = plan(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest,
            keep: world.resource::<Keep>(),
            jobs: &jobs,
        });
        for j in new_jobs {
            let site = job_key(&j, forest).as_vec3() + Vec3::splat(0.5);
            jobs.board.post(j, site);
        }
        jobs.rebuild_reserved(forest);
    })
}

/// Command handler: excavate the rectangle down to `floor` (with an access ramp).
pub fn dig_area(world: &mut World, min: IVec2, max: IVec2, floor: i32) {
    plan_and_post(world, |_| {}, |p| p.dig_plan(min, max, floor).blocks.into_iter().map(WorkJob::Dig).collect());
}

pub fn designate(world: &mut World, kind: DesignationKind, min: IVec2, max: IVec2) {
    let (lo, hi) = clamp_rect(min, max);
    match kind {
        DesignationKind::Chop => {
            plan_and_post(world, |_| {}, |p| p.chop_targets(min, max).into_iter().map(WorkJob::Chop).collect());
        }
        DesignationKind::Deconstruct => plan_and_post(
            world,
            // Unbuilt blueprints in the area are simply dropped.
            |board| board.retain(|j| !matches!(j, WorkJob::Build(b, _) | WorkJob::Construct(b, _) if in_rect(IVec2::new(b.x, b.z), lo, hi))),
            |p| p.deconstruct_targets(min, max).into_iter().map(WorkJob::Dig).collect(),
        ),
    }
}
pub fn cancel(world: &mut World, min: IVec2, max: IVec2) {
    let (lo, hi) = clamp_rect(min, max);
    world.resource_scope(|world, mut jobs: Mut<Jobs>| {
        let forest = world.resource::<Forest>();
        jobs.board.retain(|j| {
            let k = job_key(j, forest);
            !in_rect(IVec2::new(k.x, k.z), lo, hi)
        });
        jobs.rebuild_reserved(forest);
    });
}

pub fn build_stairs(world: &mut World, from: IVec2, to: IVec2) {
    let wall = world.resource::<Blocks>().wall;
    plan_and_post(world, |_| {}, |p| p.stair_targets(from, to).into_iter().map(|t| WorkJob::Build(t, wall)).collect());
}

pub fn build_wall(world: &mut World, from: IVec2, to: IVec2, height: i32) {
    let wall = world.resource::<Blocks>().wall;
    plan_and_post(world, |_| {}, |p| p.wall_targets(from, to, height).into_iter().map(|t| WorkJob::Build(t, wall)).collect());
}

pub fn order_move(world: &mut World, units: &[Entity], to: IVec2) {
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
    world.resource_scope(|world, mut jobs: Mut<Jobs>| {
        world.resource_scope(|world, nav: Mut<Navigation>| {
            for (i, &e) in units.iter().enumerate() {
                let Some(mut ent) = world.get_entity_mut(e).ok() else { continue };
                let Some(pos) = ent.get::<CharacterBody>().map(|b| b.position) else { continue };
                let Some(mut w) = ent.get_mut::<Worker>() else { continue };
                if let Task::Work(id) | Task::Fetch(id) = w.task {
                    jobs.board.release(id, 0);
                }
                let target = to + OFFSETS[i % OFFSETS.len()] * (1 + i as i32 / 9);
                // Aim for the clicked surface's level (e.g. the top of a wall).
                let level = nav.surface_at(to).map(|s| s.y);
                w.path = nav.find_path(pos, Goal::Near { column: target, radius: 1, level }).unwrap_or_default();
                w.task = Task::Move;
                w.stuck = 0.0;
            }
        });
    });
}

pub fn train(world: &mut World) {
    let cost = train_cost();
    if !world.resource_mut::<Stockpile>().0.spend(&cost) {
        return;
    }
    let keep = world.resource::<Keep>().clone();
    let tick = world.resource::<Time>().tick;
    let a = (tick % 360) as f32 * 0.37;
    let p = keep.base.as_vec3() + Vec3::new(0.5 + a.cos() * 3.0, 0.0, 0.5 + a.sin() * 3.0);
    spawn_worker(world, p);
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

#[allow(clippy::too_many_arguments)]
fn worker_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    forest: Res<Forest>,
    nav: Res<Navigation>,
    mut jobs: ResMut<Jobs>,
    mut stock: ResMut<Stockpile>,
    dropoffs: Query<(&DropOff, &Position), Without<Worker>>,
    others: Query<&CharacterBody, Without<Worker>>,
    mut workers: Query<(Entity, &mut Worker, &mut CharacterBody, &mut Position)>,
    mut farms: Query<(&Building, &mut Farm)>,
    mut scratch: Local<Vec<Aabb>>,
) {
    let dt = time.fixed_dt;
    let tick = time.tick;
    let mut occupied: Vec<Aabb> = others.iter().map(|b| b.aabb()).collect();
    occupied.extend(workers.iter().map(|(_, _, b, _)| b.aabb()));

    for (entity, mut w, mut body, mut position) in &mut workers {
        let agent = entity.to_bits();
        let w = &mut *w;

        // --- Move along the current path. -------------------------------------------------
        let here = body.position;
        let mut wish = Vec2::ZERO;
        while let Some(&wp) = w.path.first() {
            let d = Vec2::new(wp.x - here.x, wp.z - here.z);
            if d.length() < 0.3 || (w.path.len() > 1 && d.length() < 0.6) {
                w.path.remove(0);
                continue;
            }
            wish = d.normalize() * SPEED;
            break;
        }
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity += physics.gravity * dt;
        let geo = VoxelGeometry { world: &world, registry: &reg };
        let res = move_and_slide(&mut body, dt, &geo, &mut scratch);
        if (res.blocked[0] || res.blocked[2]) && body.grounded && wish != Vec2::ZERO {
            body.velocity.y = JUMP_SPEED;
        }
        let moved = Vec2::new(body.position.x - here.x, body.position.z - here.z).length();
        w.stuck = if wish != Vec2::ZERO && moved < SPEED * dt * 0.25 { w.stuck + dt } else { 0.0 };
        position.0 = body.aabb().center();
        let pos = body.position;

        // Stuck for a while: re-plan from here toward the same goal.
        if w.stuck > 1.5 {
            w.stuck = 0.0;
            w.repaths += 1;
            let goal = task_goal(w.task, w.carrying, &jobs, &forest, &dropoffs, pos);
            w.path = goal.and_then(|g| nav.find_path(pos, g)).unwrap_or_default();
            if w.repaths > 3 {
                abandon(w, &mut jobs, tick);
            }
            continue;
        }

        // --- Act on the task. ---------------------------------------------------------------
        let job_alive = |id: JobId, jobs: &Jobs| jobs.board.get(id).is_some_and(|j| j.claimed_by == Some(agent));
        match w.task {
            Task::Idle => {
                let carrying = w.carrying;
                let job = match carrying {
                    // Keep gathering the same resource nearby until full, then haul.
                    Some((r, n)) if n < CARRY_CAPACITY => jobs.board.find_nearest(pos, tick, |j| {
                        matches!(j, WorkJob::Dig(p) if blocks.dig_yield(world.get(*p)).is_none_or(|(y, _)| y == r)
                            && p.as_vec3().distance(pos) < 12.0
                            && !jobs.reserved.contains(&(*p + IVec3::Y)))
                    }),
                    Some(_) => None,
                    None => jobs.board.find_nearest(pos, tick, |j| job_ready(j, &world, &reg, &stock, &jobs.reserved)),
                };
                if let Some(id) = job {
                    let data = jobs.board.get(id).unwrap().data;
                    let fetch = matches!(data, WorkJob::Build(..)) && carrying.is_none();
                    let task = if fetch { Task::Fetch(id) } else { Task::Work(id) };
                    match task_goal(task, carrying, &jobs, &forest, &dropoffs, pos).and_then(|g| nav.find_path(pos, g)) {
                        Some(path) => {
                            jobs.board.claim(id, agent);
                            start(w, task, path);
                            w.work_left = work_time(&data, &world, &reg);
                        }
                        None => jobs.board.release(id, tick + RETRY_TICKS),
                    }
                } else if carrying.is_some() {
                    let path = task_goal(Task::Deliver, carrying, &jobs, &forest, &dropoffs, pos)
                        .and_then(|g| nav.find_path(pos, g))
                        .unwrap_or_default();
                    start(w, Task::Deliver, path);
                }
            }
            Task::Move => {
                if w.path.is_empty() {
                    w.task = Task::Idle;
                }
            }
            Task::Fetch(id) => {
                if !job_alive(id, &jobs) {
                    w.task = Task::Idle;
                } else if w.path.is_empty() {
                    let near = dropoffs.iter().any(|(d, p)| d.in_reach(p.0, pos));
                    let (r, n) = wall_cost();
                    if near && stock.0.take(r, n) == n {
                        w.carrying = Some((r, n));
                        let goal = task_goal(Task::Work(id), w.carrying, &jobs, &forest, &dropoffs, pos);
                        let path = goal.and_then(|g| nav.find_path(pos, g)).unwrap_or_default();
                        start(w, Task::Work(id), path);
                    } else {
                        abandon(w, &mut jobs, tick);
                    }
                }
            }
            Task::Work(id) => {
                if !job_alive(id, &jobs) {
                    w.task = Task::Idle;
                } else if w.path.is_empty() {
                    let job = jobs.board.get(id).unwrap();
                    let (data, site) = (job.data, job.site);
                    let d = site - body.aabb().center();
                    if Vec2::new(d.x, d.z).length() > REACH_XZ || d.y.abs() > REACH_Y {
                        abandon(w, &mut jobs, tick);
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
                                if let Some((r, n)) = blocks.dig_yield(b) {
                                    let have = w.carrying.map_or(0, |c| c.1);
                                    w.carrying = Some((r, have + n));
                                }
                            }
                            jobs.board.complete(id);
                            jobs.reserved.remove(&p);
                            w.task = Task::Idle;
                        }
                        WorkJob::Chop(i) => {
                            let logs = forest.trees[i].fell(&mut world, blocks.log, blocks.leaves);
                            jobs.board.complete(id);
                            jobs.reserved.remove(&forest.trees[i].base);
                            w.carrying = Some((WOOD, logs * 2));
                            w.task = Task::Idle;
                        }
                        WorkJob::Build(p, block) => {
                            let cell = Aabb::new(p.as_vec3(), p.as_vec3() + Vec3::ONE);
                            if !world.get(p).is_air() {
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle; // keeps the material; it gets delivered back
                            } else if occupied.iter().any(|b| b.intersects(&cell)) {
                                w.work_left = 0.5; // someone is standing there; try again shortly
                            } else {
                                world.set(p, block);
                                w.carrying = None;
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle;
                            }
                        }
                        WorkJob::Construct(p, block) => {
                            let cell = Aabb::new(p.as_vec3(), p.as_vec3() + Vec3::ONE);
                            if !world.get(p).is_air() {
                                jobs.board.complete(id);
                                jobs.reserved.remove(&p);
                                w.task = Task::Idle;
                            } else if occupied.iter().any(|b| b.intersects(&cell)) {
                                w.work_left = 0.5;
                            } else {
                                world.set(p, block);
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
                            }
                            jobs.board.complete(id);
                            jobs.reserved.remove(&origin);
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
                if dropoffs.iter().any(|(d, p)| d.accepts(r) && d.in_reach(p.0, pos)) {
                    stock.0.add(r, n);
                    w.carrying = None;
                    w.task = Task::Idle;
                } else if w.path.is_empty() {
                    let goal = task_goal(Task::Deliver, w.carrying, &jobs, &forest, &dropoffs, pos);
                    w.path = goal.and_then(|g| nav.find_path(pos, g)).unwrap_or_default();
                    if w.path.is_empty() {
                        w.stuck += 0.5; // nowhere to go; the stuck logic will eventually reset us
                    }
                }
            }
        }
    }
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

fn job_ready(job: &WorkJob, world: &VoxelWorld, reg: &BlockRegistry, stock: &Stockpile, reserved: &HashSet<IVec3>) -> bool {
    match *job {
        // Dig stacks from the top down: wait while the block above is also designated.
        WorkJob::Dig(p) => !reserved.contains(&(p + IVec3::Y)),
        WorkJob::Chop(_) | WorkJob::Harvest(_) => true,
        WorkJob::Construct(p, _) => supported(world, reg, p),
        WorkJob::Build(p, _) => {
            let (r, n) = wall_cost();
            supported(world, reg, p) && stock.0.get(r) >= n
        }
    }
}

fn work_time(job: &WorkJob, world: &VoxelWorld, reg: &BlockRegistry) -> f32 {
    match *job {
        WorkJob::Dig(p) => 0.3 + 0.3 * reg.get(world.get(p)).hardness as f32,
        WorkJob::Chop(_) | WorkJob::Harvest(_) => 3.0,
        WorkJob::Build(..) | WorkJob::Construct(..) => 1.0,
    }
}

/// Where a worker should walk for `task`.
fn task_goal(
    task: Task,
    carrying: Option<(ResourceId, u32)>,
    jobs: &Jobs,
    forest: &Forest,
    dropoffs: &Query<(&DropOff, &Position), Without<Worker>>,
    from: Vec3,
) -> Option<Goal> {
    let nearest_dropoff = |r: Option<ResourceId>| {
        dropoffs
            .iter()
            .filter(|(d, _)| r.is_none_or(|r| d.accepts(r)))
            .min_by(|a, b| a.1.0.distance_squared(from).total_cmp(&b.1.0.distance_squared(from)))
            .map(|(d, p)| Goal::Near {
                column: IVec2::new(p.0.x.floor() as i32, p.0.z.floor() as i32),
                radius: d.path_radius(),
                level: None,
            })
    };
    match task {
        Task::Idle | Task::Move => None,
        Task::Deliver => nearest_dropoff(carrying.map(|c| c.0)),
        Task::Fetch(_) => nearest_dropoff(Some(wall_cost().0)),
        Task::Work(id) => match jobs.board.get(id)?.data {
            WorkJob::Dig(p) => Some(Goal::Reach { block: p, beside: false }),
            WorkJob::Chop(i) => Some(Goal::Reach { block: forest.trees[i].base, beside: true }),
            WorkJob::Build(p, _) | WorkJob::Construct(p, _) => Some(Goal::Reach { block: p, beside: true }),
            // Stand on the crop beds.
            WorkJob::Harvest(origin) => Some(Goal::Reach { block: origin + IVec3::new(1, 0, 1), beside: false }),
        },
    }
}

/// Drop jobs whose target changed under them (e.g. an enemy broke the block first).
fn validate_jobs(
    time: Res<Time>,
    world: Res<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    forest: Res<Forest>,
    mut jobs: ResMut<Jobs>,
    farms: Query<&Building, With<Farm>>,
) {
    if !time.tick.is_multiple_of(15) {
        return;
    }
    let before = jobs.board.len();
    jobs.board.retain(|j| match *j {
        WorkJob::Dig(p) => {
            let d = reg.get(world.get(p));
            d.solid && d.hardness > 0
        }
        WorkJob::Chop(i) => forest.trees[i].standing(&world, blocks.log),
        WorkJob::Build(p, _) | WorkJob::Construct(p, _) => world.get(p).is_air(),
        WorkJob::Harvest(origin) => farms.iter().any(|b| b.origin == origin && b.complete),
    });
    if jobs.board.len() != before {
        jobs.rebuild_reserved(&forest);
    }
}

fn worker_deaths(mut commands: Commands, mut jobs: ResMut<Jobs>, q: Query<(Entity, &Health), With<Worker>>) {
    for (e, h) in &q {
        if h.dead() {
            jobs.board.release_all(e.to_bits());
            commands.entity(e).despawn();
        }
    }
}