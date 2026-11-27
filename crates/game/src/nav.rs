use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, UVec2, Vec3};
use vs_core::{App, Plugin, Time};
use vs_nav::{FlowField, astar_where};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelNavGrid;

use crate::SimSet;
use crate::keep::Keep;
use crate::world::WorldBounds;

/// Ground navigation: the terrain grid, the enemies' flow field toward the keep, and A* for
/// workers.
#[derive(Resource)]
pub struct Navigation {
    pub grid: VoxelNavGrid,
    pub field: FlowField,
    goals: Vec<IVec2>,
    field_dirty: bool,
    cooldown: f32,
}

/// Minimum seconds between flow-field rebuilds while the world is being edited.
const FIELD_REBUILD_INTERVAL: f32 = 1.0;
/// A* gives up after this many expansions (keeps worst-case cost per request bounded).
const MAX_EXPANDED: usize = 40_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    /// Stand on the cell or any neighbour.
    At(IVec2),
    /// Stand on a neighbour, not on the cell itself (e.g. building a block there).
    Beside(IVec2),
    /// Stand within `radius` cells of the target.
    Near(IVec2, i32),
}

impl Navigation {
    /// Walking path (workers) from `from` to `goal`, as world-space waypoints at standing height.
    pub fn find_path(&self, from: Vec3, goal: Goal) -> Option<Vec<Vec3>> {
        let g = &self.grid;
        let start = g.world_to_cell(from.x, from.z);
        let (target_world, radius) = match goal {
            Goal::At(c) | Goal::Beside(c) => (c, 1),
            Goal::Near(c, r) => (c, r),
        };
        let target = target_world - g.origin;
        let is_goal = |p: IVec2| {
            let d = (p - target).abs().max_element();
            match goal {
                Goal::At(_) => d <= 1,
                Goal::Beside(_) => d == 1,
                Goal::Near(_, r) => d <= r,
            }
        };
        let cells = astar_where(&g.walkers(), start, target, radius, &is_goal, MAX_EXPANDED)?;
        Some(
            cells
                .into_iter()
                .skip(1)
                .map(|c| {
                    let (x, z) = g.cell_center(c);
                    Vec3::new(x, g.height(c).unwrap_or(0) as f32, z)
                })
                .collect(),
        )
    }

    /// Standing height of the column under world (x, z).
    pub fn ground(&self, x: f32, z: f32) -> Option<i32> {
        self.grid.height(self.grid.world_to_cell(x, z))
    }

    pub fn surface_at(&self, column: IVec2) -> Option<IVec3> {
        self.grid.surface(column - self.grid.origin)
    }
}

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        let bounds = *app.world.resource::<WorldBounds>();
        let keep = app.world.resource::<Keep>().clone();
        let (min, max) = (bounds.min_block(), bounds.max_block());
        let size = UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
        let grid = VoxelNavGrid::build(
            app.world.resource::<VoxelWorld>(),
            app.world.resource::<BlockRegistry>(),
            IVec2::new(min.x, min.z),
            size,
            (min.y, max.y),
        );
        // Enemies converge on the ring of cells around the keep.
        let r = keep.half + 1;
        let mut goals = Vec::new();
        for z in -r..=r {
            for x in -r..=r {
                if x.abs() == r || z.abs() == r {
                    goals.push(IVec2::new(keep.base.x + x, keep.base.z + z) - grid.origin);
                }
            }
        }
        let field = FlowField::compute(&grid.diggers(), &goals);
        app.world.insert_resource(Navigation { grid, field, goals, field_dirty: false, cooldown: 0.0 });
        app.fixed.add_systems(update_navigation.in_set(SimSet::Cleanup));
    }
}

fn update_navigation(mut world: ResMut<VoxelWorld>, reg: Res<BlockRegistry>, time: Res<Time>, mut nav: ResMut<Navigation>) {
    let edits = world.take_edits();
    if !edits.is_empty() {
        let origin = nav.grid.origin;
        for e in edits {
            nav.grid.update_column(&world, &reg, IVec2::new(e.x, e.z) - origin);
        }
        nav.field_dirty = true;
    }
    nav.cooldown -= time.fixed_dt;
    if nav.field_dirty && nav.cooldown <= 0.0 {
        let field = FlowField::compute(&nav.grid.diggers(), &nav.goals);
        nav.field = field;
        nav.field_dirty = false;
        nav.cooldown = FIELD_REBUILD_INTERVAL;
    }
}
