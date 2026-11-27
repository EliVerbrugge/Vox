//! The keep: the player's heart. Workers deliver resources to it; if it falls, the game is lost.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, Plugin, Position};
use vs_voxel::{BlockRegistry, VoxelWorld};

use crate::world::{Blocks, WorldBounds};

#[derive(Resource, Debug, Clone)]
pub struct Keep {
    /// Centre column, lowest keep block.
    pub base: IVec3,
    /// Footprint is `(2 * half + 1)` blocks square.
    pub half: i32,
    pub height: i32,
    pub hp: f32,
    pub max_hp: f32,
}

impl Keep {
    pub fn center(&self) -> Vec3 {
        self.base.as_vec3() + Vec3::new(0.5, self.height as f32 * 0.5, 0.5)
    }

    /// Horizontal distance from `p` to the keep's footprint (0 inside).
    pub fn distance_xz(&self, p: Vec3) -> f32 {
        let lo = (self.base - IVec3::new(self.half, 0, self.half)).as_vec3();
        let hi = (self.base + IVec3::new(self.half + 1, 0, self.half + 1)).as_vec3();
        let dx = (lo.x - p.x).max(p.x - hi.x).max(0.0);
        let dz = (lo.z - p.z).max(p.z - hi.z).max(0.0);
        (dx * dx + dz * dz).sqrt()
    }

    pub fn destroyed(&self) -> bool {
        self.hp <= 0.0
    }
}

/// A building that accepts resource deliveries. `accepts` is a bitmask of resource ids.
/// The building's [`Position`] is its footprint centre.
#[derive(Component, Debug, Clone, Copy)]
pub struct DropOff {
    pub accepts: u32,
    /// Half the footprint width, in blocks.
    pub half_extent: f32,
}

impl DropOff {
    pub fn accepts(&self, r: vs_economy::ResourceId) -> bool {
        self.accepts & (1 << r.0) != 0
    }

    /// Can a worker standing at `worker` hand over goods to a drop-off at `at`?
    pub fn in_reach(&self, at: Vec3, worker: Vec3) -> bool {
        let d = (worker - at).abs();
        d.x.max(d.z) - self.half_extent <= 2.0
    }

    /// Path-finding radius (in cells, from the centre column) of the ring right outside the
    /// footprint, where workers should stand.
    pub fn path_radius(&self) -> i32 {
        (self.half_extent - 0.5).round() as i32 + 1
    }
}

/// Marks the drop-off entity that represents the keep.
#[derive(Component, Debug)]
pub struct KeepBuilding;

pub struct KeepPlugin;

impl Plugin for KeepPlugin {
    fn build(&self, app: &mut App) {
        let bounds = *app.world.resource::<WorldBounds>();
        let blocks = *app.world.resource::<Blocks>();
        let surface = {
            let reg = app.world.resource::<BlockRegistry>();
            let world = app.world.resource::<VoxelWorld>();
            world.top_where(0, 0, bounds.min_block().y, bounds.max_block().y, |b| reg.is_solid(b)).unwrap_or(0)
        };
        let keep = Keep { base: IVec3::new(0, surface + 1, 0), half: 1, height: 4, hp: 200.0, max_hp: 200.0 };

        let mut world = app.world.resource_mut::<VoxelWorld>();
        for y in 0..keep.height {
            for z in -keep.half..=keep.half {
                for x in -keep.half..=keep.half {
                    world.set(keep.base + IVec3::new(x, y, z), blocks.keep);
                }
            }
        }
        // Corner turrets on top, for silhouette.
        for (x, z) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            world.set(keep.base + IVec3::new(x, keep.height, z), blocks.keep);
        }
        // Make sure the ground right around the keep is solid and level for workers.
        for z in -keep.half - 2..=keep.half + 2 {
            for x in -keep.half - 2..=keep.half + 2 {
                let p = IVec3::new(x, surface, z);
                let id = world.get(p);
                if id.is_air() || id == blocks.water {
                    world.set(p, blocks.dirt);
                }
            }
        }
        world.take_edits();

        let id = app.world.resource_mut::<vs_core::NetIds>().allocate();
        app.world.spawn((
            KeepBuilding,
            id,
            DropOff { accepts: u32::MAX, half_extent: keep.half as f32 + 0.5 },
            Position(keep.center()),
        ));
        app.world.insert_resource(keep);
    }
}
