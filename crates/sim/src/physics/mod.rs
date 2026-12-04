//! How units move through the world: walking, stepping and jumping up a block, swimming and
//! floating up in deep water, climbing ladders, and colliding with the blocks around them
//! (`vs_physics`, over the voxel world through `vs_voxel_adapters::VoxelGeometry`).
//!
//! Units decide where they want to go (a wish velocity, the next waypoint); [`walk`] moves them
//! one tick. Workers, soldiers, enemies and carts all go through it.

use vs_core::glam::{Vec2, Vec3};
use vs_core::{Aabb, App, Plugin};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel_adapters::VoxelGeometry;

/// Installs the physics settings (gravity).
pub struct PhysicsPlugin;

impl Plugin for PhysicsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<PhysicsConfig>();
    }
}

/// How a kind of unit gets about.
#[derive(Debug, Clone, Copy)]
pub struct Gait {
    /// Upward speed of a jump onto the block in its way.
    pub jump: f32,
    /// Upward speed hauling itself out of the water (up a bank two blocks high).
    pub climb_out: f32,
    /// Swims (slowly, floating up to the surface) in deep water; otherwise it just sinks.
    pub swims: bool,
    /// Climbs ladders.
    pub climbs: bool,
}

impl Gait {
    /// Something on legs: swims and climbs ladders.
    pub const fn walker(jump: f32, climb_out: f32) -> Self {
        Self { jump, climb_out, swims: true, climbs: true }
    }

    /// A cart: rolls, hops up a block, neither swims nor climbs.
    pub const CART: Gait = Gait { jump: 8.5, climb_out: 8.5, swims: false, climbs: false };
}

/// What happened in a [`walk`] step.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    /// In deep water.
    pub swimming: bool,
    /// On a ladder, going up or down it.
    pub climbing: bool,
}

/// Move `body` one tick of `dt` seconds: at `wish` across the ground (slowed in deep water, so
/// `wish` comes back as the speed actually asked for), falling under `gravity`, up the ladder
/// towards `next` (the next waypoint), and jumping when a block is in the way.
#[allow(clippy::too_many_arguments)]
pub fn walk(body: &mut CharacterBody, wish: &mut Vec2, next: Option<Vec3>, gait: &Gait, geo: &VoxelGeometry, gravity: Vec3, dt: f32, scratch: &mut Vec<Aabb>) -> Step {
    let swimming = gait.swims && crate::water::swimming(geo.world, geo.registry, body);
    if swimming {
        *wish *= crate::water::SWIM_SPEED;
    }
    body.velocity.x = wish.x;
    body.velocity.z = wish.y;
    body.velocity += gravity * dt;
    if swimming {
        crate::water::float(body, dt);
    }
    let climbing = gait.climbs && crate::navigation::ladders::climb(geo.world, geo.registry, body, next);
    let res = move_and_slide(body, dt, geo, scratch);
    if (res.blocked[0] || res.blocked[2]) && (body.grounded || swimming) && *wish != Vec2::ZERO && !climbing {
        body.velocity.y = if swimming { gait.climb_out } else { gait.jump };
    }
    Step { swimming, climbing }
}
