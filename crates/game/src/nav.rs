use std::collections::BTreeSet;

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, UVec2, Vec2, Vec3};
use vs_core::{App, Plugin, Time};
use vs_nav::{FlowField, FlowFieldJob, NavGraph, NodeId, astar};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelNavGraph;

use crate::SimSet;
use crate::keep::Keep;
use crate::world::WorldBounds;

/// Ground navigation over the layered voxel graph: A* for workers and a flow field toward the
/// keep for enemies.
#[derive(Resource)]
pub struct Navigation {
    /// Workers' view (doors are open), always up to date with the world.
    pub graph: VoxelNavGraph,
    /// Enemies' view (doors are solid), always up to date with the world.
    dig_graph: VoxelNavGraph,
    /// Snapshot the flow field was computed on (node ids in `field` refer to this).
    field_graph: VoxelNavGraph,
    pub field: FlowField,
    /// Where enemies head: the ring of columns round each standing keep, with that keep's floor.
    goals: Vec<(IVec2, i32)>,
    field_dirty: bool,
    cooldown: f32,
    /// A field being computed a slice per tick on its own snapshot of `dig_graph`; replaces
    /// `field` and `field_graph` when done.
    pending: Option<(VoxelNavGraph, FlowFieldJob)>,
    /// A mirror that doesn't simulate (see `replica`): only the walking graph is kept (the
    /// enemy graph and flow field are the simulation's business).
    mirror: bool,
    /// A creative game: no enemies, so no flow field to keep up.
    no_enemies: bool,
    /// A field has been finished (the first one builds over the first seconds of a game).
    field_ready: bool,
}

/// Minimum seconds between flow-field rebuilds while the world is being edited.
const FIELD_REBUILD_INTERVAL: f32 = 1.0;
/// Flow-field work per tick (nodes expanded, roughly). A rebuild of the default 1152-block map is
/// a few million units, so it is spread over a few seconds of ticks instead of stalling one frame. Counted
/// in work, not time, so every peer finishes on the same tick.
const FIELD_WORK_PER_TICK: usize = 40_000;
/// A* gives up after this many expansions (keeps worst-case cost per request bounded).
const MAX_EXPANDED: usize = 40_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    /// Stand where a worker can reach block `block`: a neighbouring column (or its own column if
    /// `beside` is false) at a height within arm's reach.
    Reach { block: IVec3, beside: bool },
    /// Like `Reach` (beside), but also from two columns away (straight out or a knight's move:
    /// within arm's length): builders set a roof's middle from outside the walls, so a house
    /// whose doorway is blocked still gets finished. Also higher: up to five blocks above the feet.
    ReachOver { block: IVec3 },
    /// Stand on a surface within `radius` columns of `column`; if `level` is set, within one
    /// block of that height (e.g. "on top of the wall", not "on the ground next to it").
    Near { column: IVec2, radius: i32, level: Option<i32> },
}

impl Navigation {
    /// Walking path (workers, soldiers, carts) from a body's feet to `goal`, as world-space
    /// waypoints. It never wades into water: rivers need a bridge.
    pub fn find_path(&self, from: Vec3, goal: Goal) -> Option<Vec<Vec3>> {
        self.find_path_within(from, goal, MAX_EXPANDED)
    }

    /// [`Navigation::find_path`] with its own search budget (`max_expanded` nodes), for long
    /// trips across the map (trade carts).
    pub fn find_path_within(&self, from: Vec3, goal: Goal, max_expanded: usize) -> Option<Vec<Vec3>> {
        let g = &self.graph;
        let start = g.node_under(from)?;
        let (target, radius) = match goal {
            Goal::Reach { block, .. } => (IVec2::new(block.x, block.z), 1),
            Goal::ReachOver { block } => (IVec2::new(block.x, block.z), 2),
            Goal::Near { column, radius, .. } => (column, radius),
        };
        let is_goal = |n: NodeId| {
            let c = g.node_column(n);
            let d = (c - target).abs().max_element();
            match goal {
                Goal::Reach { block, beside } => {
                    // Feet height minus block height: reach up to 3 blocks above the feet
                    // (e.g. the top of a windmill) or 2 below (digging down beside you).
                    // Not while swimming: workers work from dry footing.
                    let dy = g.surface(n).y - block.y;
                    d <= 1 && !(beside && d == 0) && (-3..=2).contains(&dy) && !g.surface(n).water
                }
                Goal::ReachOver { block } => {
                    let off = c - target;
                    let dy = g.surface(n).y - block.y;
                    // Up to five blocks above the feet (builders bring ladders: a windmill's top).
                    d >= 1 && off.length_squared() <= 5 && (-5..=2).contains(&dy) && !g.surface(n).water
                }
                Goal::Near { radius, level, .. } => d <= radius && level.is_none_or(|y| (g.surface(n).y - y).abs() <= 1),
            }
        };
        let view = g.dry_walkers();
        // Octile distance to the goal region (admissible: every horizontal step costs >= 1).
        let heuristic = |n: NodeId| {
            let d = ((g.node_column(n) - target).abs() - IVec2::splat(radius)).max(IVec2::ZERO).as_vec2();
            d.max_element() + (std::f32::consts::SQRT_2 - 1.0) * d.min_element()
        };
        let nodes = astar(&view, start, &is_goal, &heuristic, max_expanded)?;
        Some(nodes.into_iter().skip(1).map(|n| view.position(n)).collect())
    }

    /// Standing height of the topmost surface under world (x, z).
    pub fn ground(&self, x: f32, z: f32) -> Option<i32> {
        self.graph.top_height(IVec2::new(x.floor() as i32, z.floor() as i32))
    }

    /// The topmost standing cell of a column (what the player sees and clicks from above).
    pub fn surface_at(&self, column: IVec2) -> Option<IVec3> {
        self.graph.top_height(column).map(|y| IVec3::new(column.x, y, column.y))
    }

    /// Is the top of this column under water?
    pub fn is_water(&self, column: IVec2) -> bool {
        self.graph.top(column).is_some_and(|n| self.graph.surface(n).water)
    }

    /// Can a boat float through this column: open water on top, or water under something
    /// (a bridge) with a boat's height of clear air above the surface.
    pub fn boat_water(&self, column: IVec2) -> bool {
        // (Water below, and the topmost standing place well clear of the surface.)
        self.is_water(column)
            || self.graph.surfaces(column).last().is_some_and(|top| top.y >= crate::world::WATER_LEVEL + 4)
                && self.graph.surfaces(column).iter().any(|s| s.water)
    }

    /// Map extent in world columns: (min corner, size).
    pub fn extent(&self) -> (IVec2, UVec2) {
        (self.graph.origin, self.graph.size)
    }

    /// Where an enemy with feet at `feet` should walk next, following the flow field.
    pub fn flow_step(&self, feet: Vec3) -> Option<Vec3> {
        let g = &self.field_graph;
        let n = g.node_under(feet)?;
        let next = self.field.next(n)?;
        let c = g.node_column(next);
        Some(Vec3::new(c.x as f32 + 0.5, g.surface(next).y as f32, c.y as f32 + 0.5))
    }

    /// A surface in `column` from which enemies can reach the keep, if any.
    pub fn enemy_spawn(&self, column: IVec2) -> Option<Vec3> {
        let g = &self.field_graph;
        let n = g.top(column)?;
        self.field.distance(n).is_finite().then(|| {
            let s = g.surface(n);
            Vec3::new(column.x as f32 + 0.5, s.y as f32 + 0.1, column.y as f32 + 0.5)
        })
    }

    /// Horizontal direction of travel toward `to` from `from`.
    pub fn heading(from: Vec3, to: Vec3) -> Vec2 {
        Vec2::new(to.x - from.x, to.z - from.z).normalize_or_zero()
    }

    /// Head for the keeps still standing: when one falls, the field is worked out again without
    /// it, and its attackers go on to the next nearest. (Once none stand, nothing changes.)
    pub fn set_keeps(&mut self, keeps: &crate::players::PerPlayer<Keep>) {
        let goals = keep_goals(keeps);
        if !goals.is_empty() && goals != self.goals {
            self.goals = goals;
            self.field_dirty = true;
        }
    }

    /// Start computing a field for the current world (enemies keep following the old one).
    fn start_field(&mut self) -> (VoxelNavGraph, FlowFieldJob) {
        let g = self.dig_graph.clone();
        let goals: Vec<NodeId> = self
            .goals
            .iter()
            .flat_map(|&(c, floor)| g.surfaces(c).iter().map(move |s| (c, s.y, floor)))
            .filter(|&(_, y, floor)| (y - floor).abs() <= 1)
            .map(|(c, y, _)| (c, y))
            .filter_map(|(c, y)| g.node_at(c, y))
            .collect();
        let job = FlowFieldJob::new(&g.diggers(), &goals);
        (g, job)
    }

    /// Make sure there is a field to follow: finish the first one now if it's still being
    /// worked out a slice per tick (no change once one is done).
    pub fn ensure_field(&mut self) {
        if self.field_ready || self.mirror || self.no_enemies {
            return;
        }
        let (g, mut job) = self.pending.take().unwrap_or_else(|| self.start_field());
        while !job.step(&g.diggers(), usize::MAX) {}
        self.field = job.finish();
        self.field_graph = g;
        self.field_ready = true;
    }

    /// Advance the field computation by one tick's worth of work.
    fn step_field(&mut self) {
        if self.no_enemies {
            return;
        }
        if self.pending.is_none() && self.field_dirty && self.cooldown <= 0.0 {
            self.pending = Some(self.start_field());
            self.field_dirty = false;
            self.cooldown = FIELD_REBUILD_INTERVAL;
        }
        let Some((g, job)) = &mut self.pending else { return };
        if job.step(&g.diggers(), FIELD_WORK_PER_TICK) {
            let (g, job) = self.pending.take().unwrap();
            self.field = job.finish();
            self.field_graph = g;
            self.field_ready = true;
        }
    }
}

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        let bounds = *app.world.resource::<WorldBounds>();
        let keeps = app.world.resource::<crate::players::PerPlayer<Keep>>().clone();
        let (min, max) = (bounds.min_block(), bounds.max_block());
        let size = UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
        let door = app.world.resource::<crate::world::Blocks>().door;
        let (vw, reg) = (app.world.resource::<VoxelWorld>(), app.world.resource::<BlockRegistry>());
        let origin = IVec2::new(min.x, min.z);
        let mirror = app.world.contains_resource::<crate::replica::MirrorApp>();
        let creative = app.world.get_resource::<crate::maps::GameConfig>().is_some_and(|c| c.creative);
        // Friendly units walk through doors; enemies (simulation only) don't. One pass for both.
        let (graph, dig_graph) = if mirror {
            (VoxelNavGraph::build_with(vw, reg, origin, size, (min.y, max.y), &[door]), VoxelNavGraph::build(vw, reg, origin, UVec2::ZERO, (min.y, max.y)))
        } else {
            let mut g = VoxelNavGraph::build_several(vw, reg, origin, size, (min.y, max.y), &[&[door], &[]]);
            let dig = g.pop().expect("two graphs");
            (g.pop().expect("two graphs"), dig)
        };
        let mut nav = Navigation {
            field_graph: dig_graph.clone(),
            dig_graph,
            graph,
            field: FlowField::default(),
            goals: keep_goals(&keeps),
            field_dirty: false,
            cooldown: 0.0,
            pending: None,
            mirror,
            no_enemies: creative,
            field_ready: false,
        };
        // The enemy flow field builds a slice per tick from the start (see `ensure_field`).
        if !mirror && !creative {
            nav.pending = Some(nav.start_field());
        }
        app.world.insert_resource(nav);
        app.world.init_resource::<Doors>();
        app.fixed.add_systems(update_navigation.in_set(SimSet::Cleanup));
    }
}

/// Positions of door blocks (for drawing them as panels). Kept up to date from block edits.
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Doors(pub BTreeSet<(i32, i32, i32)>);

pub(crate) fn update_navigation(
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<crate::world::Blocks>,
    time: Res<Time>,
    mut nav: ResMut<Navigation>,
    mut doors: ResMut<Doors>,
) {
    if apply_edits(&mut world, &reg, &blocks, &mut nav, &mut doors) {
        nav.field_dirty = true;
    }
    nav.cooldown -= time.fixed_dt;
    nav.step_field();
}

/// Bring the walking graphs and door list up to date with the block edits since last time.
/// Returns whether there were any.
fn apply_edits(world: &mut VoxelWorld, reg: &BlockRegistry, blocks: &crate::world::Blocks, nav: &mut Navigation, doors: &mut Doors) -> bool {
    let edits = world.take_edits();
    for e in &edits {
        let key = (e.x, e.y, e.z);
        if world.get(*e) == blocks.door {
            doors.0.insert(key);
        } else {
            doors.0.remove(&key);
        }
    }
    if edits.is_empty() {
        return false;
    }
    let columns: BTreeSet<(i32, i32)> = edits.iter().map(|e| (e.x, e.z)).collect();
    let columns: Vec<IVec2> = columns.into_iter().map(|(x, z)| IVec2::new(x, z)).collect();
    nav.graph.update_columns(world, reg, &columns);
    if !nav.mirror {
        nav.dig_graph.update_columns(world, reg, &columns);
    }
    true
}

/// For a mirror of the world that doesn't simulate (see `replica`): update the walking graphs
/// (for previews, picking, the minimap) and doors after edits. The enemy flow field, which
/// only the simulation uses, is left alone.
pub(crate) fn mirror_edits(world: &mut World) {
    world.resource_scope(|world, mut vw: Mut<VoxelWorld>| {
        world.resource_scope(|world, mut nav: Mut<Navigation>| {
            world.resource_scope(|world, mut doors: Mut<Doors>| {
                apply_edits(&mut vw, world.resource::<BlockRegistry>(), world.resource::<crate::world::Blocks>(), &mut nav, &mut doors);
            });
        });
    });
}

/// Where enemies converge: the ring of columns just outside each standing keep, at its floor
/// level (one field leads to whichever is nearest).
fn keep_goals(keeps: &crate::players::PerPlayer<Keep>) -> Vec<(IVec2, i32)> {
    let mut goals = Vec::new();
    for (_, keep) in keeps.iter().filter(|(_, k)| !k.destroyed()) {
        let r = keep.half + 1;
        for z in -r..=r {
            for x in -r..=r {
                if x.abs() == r || z.abs() == r {
                    goals.push((IVec2::new(keep.base.x + x, keep.base.z + z), keep.base.y));
                }
            }
        }
    }
    goals
}
