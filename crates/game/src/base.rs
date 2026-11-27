use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, Plugin};
use vs_voxel::{BlockRegistry, VoxelWorld};

use crate::world::{Blocks, WorldBounds};

/// The thing the player defends. Enemies that reach it damage it.
#[derive(Resource, Debug, Clone)]
pub struct Base {
    /// The core block's voxel position.
    pub block: IVec3,
    pub hp: f32,
    pub max_hp: f32,
}

impl Base {
    pub fn center(&self) -> Vec3 {
        self.block.as_vec3() + Vec3::splat(0.5)
    }
    pub fn destroyed(&self) -> bool {
        self.hp <= 0.0
    }
}

pub struct BasePlugin;

impl Plugin for BasePlugin {
    fn build(&self, app: &mut App) {
        let bounds = *app.world.resource::<WorldBounds>();
        let core = app.world.resource::<Blocks>().core;
        let (min, max) = (bounds.min_block(), bounds.max_block());
        let surface = {
            let reg = app.world.resource::<BlockRegistry>();
            let world = app.world.resource::<VoxelWorld>();
            world.top_where(0, 0, min.y, max.y, |b| reg.is_solid(b)).unwrap_or(0) + 1
        };
        let block = IVec3::new(0, surface, 0);
        app.world.resource_mut::<VoxelWorld>().set(block, core);
        app.world.insert_resource(Base { block, hp: 100.0, max_hp: 100.0 });
    }
}
