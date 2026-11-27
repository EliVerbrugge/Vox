use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, UVec2};
use vs_core::{App, Plugin, Time};
use vs_nav::FlowField;
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelNavGrid;

use crate::base::Base;
use crate::world::WorldBounds;

/// Ground navigation toward the base: the terrain grid plus its flow field.
#[derive(Resource)]
pub struct Navigation {
    pub grid: VoxelNavGrid,
    pub field: FlowField,
    dirty: bool,
    cooldown: f32,
}

/// Minimum seconds between flow-field rebuilds while the world is being edited.
const REBUILD_INTERVAL: f32 = 0.4;

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        let nav = rebuild(
            app.world.resource::<VoxelWorld>(),
            app.world.resource::<BlockRegistry>(),
            app.world.resource::<WorldBounds>(),
            app.world.resource::<Base>(),
        );
        app.world.insert_resource(nav);
        app.fixed.add_systems(update_navigation);
    }
}

fn rebuild(world: &VoxelWorld, reg: &BlockRegistry, bounds: &WorldBounds, base: &Base) -> Navigation {
    let (min, max) = (bounds.min_block(), bounds.max_block());
    let size = UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
    let grid = VoxelNavGrid::build(world, reg, IVec2::new(min.x, min.z), size, (min.y, max.y));
    let goal = IVec2::new(base.block.x, base.block.z) - grid.origin;
    let field = FlowField::compute(&grid, &[goal]);
    Navigation { grid, field, dirty: false, cooldown: 0.0 }
}

fn update_navigation(
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    bounds: Res<WorldBounds>,
    base: Res<Base>,
    time: Res<Time>,
    mut nav: ResMut<Navigation>,
) {
    if !world.take_edits().is_empty() {
        nav.dirty = true;
    }
    nav.cooldown -= time.fixed_dt;
    if nav.dirty && nav.cooldown <= 0.0 {
        *nav = rebuild(&world, &reg, &bounds, &base);
        nav.cooldown = REBUILD_INTERVAL;
    }
}
