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
    /// Dives: swimming into something with open water under it (a wall or a deck standing in
    /// the water), it goes under, then floats up on the far side.
    pub dives: bool,
}

impl Gait {
    /// Something on legs: swims and climbs ladders.
    pub const fn walker(jump: f32, climb_out: f32) -> Self {
        Self { jump, climb_out, swims: true, climbs: true, dives: false }
    }

    /// The same, diving under what's in its way in the water.
    pub const fn diving(self) -> Self {
        Self { dives: true, ..self }
    }

    /// A cart: rolls, hops up a block, neither swims nor climbs.
    pub const CART: Gait = Gait { jump: 8.5, climb_out: 8.5, swims: false, climbs: false, dives: false };
}

/// How fast a diver sinks (blocks a second).
const DIVE_SPEED: f32 = 2.5;
/// Deepest a diver goes under what's in its way (blocks below its feet).
const DIVE_DEPTH: i32 = 4;

/// A swimmer heading `dir` has something solid in its way (at its own height or just over its
/// head) but open water under it, within [`DIVE_DEPTH`], with room to sink to it: it should
/// dive, or stay down.
fn should_dive(body: &CharacterBody, dir: Vec2, geo: &VoxelGeometry) -> bool {
    let b = body.aabb();
    let ahead = b.center() + Vec3::new(dir.x, 0.0, dir.y) * (body.half_extents.x + 0.6);
    let (ax, az) = (ahead.x.floor() as i32, ahead.z.floor() as i32);
    let (hx, hz) = (b.center().x.floor() as i32, b.center().z.floor() as i32);
    let (bottom, top) = (b.min.y.floor() as i32, b.max.y.floor() as i32);
    let cell = |x: i32, y: i32, z: i32| geo.world.get(vs_core::glam::IVec3::new(x, y, z));
    let solid = |x, y, z| geo.registry.is_solid(cell(x, y, z));
    let wet = |x, y, z| geo.registry.is_liquid(cell(x, y, z));
    // (Up to a block over its head: once under, it stays down until it's past.)
    if !(bottom..=top + 1).any(|y| solid(ax, y, az)) {
        return false;
    }
    // (Room for its height: blocks it needs, not the cells it overlaps now.)
    let tall = (b.max.y - b.min.y).ceil() as i32;
    (0..=DIVE_DEPTH).any(|k| {
        let y0 = bottom - k;
        (y0..y0 + tall).all(|y| wet(ax, y, az)) && (y0..bottom).all(|y| wet(hx, y, hz))
    })
}

/// What happened in a [`walk`] step.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    /// In deep water.
    pub swimming: bool,
    /// On a ladder, going up or down it.
    pub climbing: bool,
}

/// Standing still on solid ground (it came to rest last step, and the ground is still there):
/// a step with nowhere to go would leave it just as it is, so it can be skipped. (Most of a
/// big colony stands idle most of the time.)
pub fn at_rest(body: &CharacterBody, geo: &VoxelGeometry) -> bool {
    if !body.grounded || body.velocity != Vec3::ZERO {
        return false;
    }
    let b = body.aabb();
    let y = (b.min.y - 0.05).floor() as i32;
    let solid = |x: i32, z: i32| {
        let id = geo.world.get(vs_core::glam::IVec3::new(x, y, z));
        geo.registry.is_solid(id) && !geo.passable.contains(&id)
    };
    (b.min.x.floor() as i32..=b.max.x.floor() as i32).any(|x| (b.min.z.floor() as i32..=b.max.z.floor() as i32).any(|z| solid(x, z)))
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
    let diving = swimming && gait.dives && *wish != Vec2::ZERO && should_dive(body, wish.normalize(), geo);
    if diving {
        body.velocity.y = -DIVE_SPEED;
    } else if swimming {
        crate::water::float(body, dt);
    }
    let climbing = gait.climbs && crate::navigation::ladders::climb(geo.world, geo.registry, body, next);
    let res = move_and_slide(body, dt, geo, scratch);
    if (res.blocked[0] || res.blocked[2]) && (body.grounded || swimming) && *wish != Vec2::ZERO && !climbing && !diving {
        body.velocity.y = if swimming { gait.climb_out } else { gait.jump };
    }
    Step { swimming, climbing }
}
