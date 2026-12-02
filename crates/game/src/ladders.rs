//! Wooden ladders: placed against a wall or cliff, from the ground up to its top, they let
//! units climb up onto it and back down (enemies too). The block is climbable and not solid;
//! the navigation graph turns a ladder into a way between its foot and the top it reaches
//! (`vs_voxel_adapters::navigation`), and units on one climb at a steady speed instead of
//! falling.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_physics::CharacterBody;
use vs_voxel::{BlockRegistry, VoxelWorld};

/// Blocks a second a unit climbs (up or down).
pub const CLIMB_SPEED: f32 = 3.0;
/// Highest wall a ladder can go up (what builders can reach from the ground).
pub const MAX_LADDER: i32 = 6;

/// Ladder cells (for drawing), kept up to date from block edits like doors.
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ladders(pub std::collections::BTreeSet<(i32, i32, i32)>);

/// Is the body on a ladder (its feet in a climbable cell, or just above one)?
pub fn on_ladder(world: &VoxelWorld, reg: &BlockRegistry, body: &CharacterBody) -> bool {
    let feet = body.position;
    let cell = IVec3::new(feet.x.floor() as i32, (feet.y + 0.05).floor() as i32, feet.z.floor() as i32);
    reg.is_climbable(world.get(cell)) || reg.is_climbable(world.get(cell - IVec3::Y))
}

/// A unit heading for `target` while on a ladder climbs toward its height at a steady speed
/// (call after gravity, before moving). True if it's climbing.
pub fn climb(world: &VoxelWorld, reg: &BlockRegistry, body: &mut CharacterBody, target: Option<Vec3>) -> bool {
    let Some(t) = target else { return false };
    if !on_ladder(world, reg, body) {
        return false;
    }
    let feet = body.position.y;
    // Up while the next stop is higher, and on up over the top edge (not standing on
    // anything, it's not quite there yet) rather than hanging just below it.
    if t.y > feet + 0.3 || (!body.grounded && t.y > feet - 0.05) {
        body.velocity.y = CLIMB_SPEED;
        true
    } else if t.y < feet - 0.3 {
        // Down: no faster than climbing (no fall).
        body.velocity.y = body.velocity.y.max(-CLIMB_SPEED);
        true
    } else {
        false
    }
}

/// Whether a waypoint at `wp` counts as reached from `here` for a unit on a ladder: also its
/// height (else it would leave the ladder mid-climb for the next one).
pub fn reached(on_ladder: bool, here: Vec3, wp: Vec3) -> bool {
    !on_ladder || (wp.y - here.y).abs() < 0.6
}

/// The ladder for the column `at`: its cells from the ground up to the top of the tallest
/// neighbouring wall (straight across) 2 to [`MAX_LADDER`] blocks higher. `Err`: why not.
pub fn plan(nav: &crate::nav::Navigation, world: &VoxelWorld, reg: &BlockRegistry, at: IVec2) -> Result<Vec<IVec3>, &'static str> {
    let ground = nav.surface_at(at).ok_or("Click the ground beside a wall")?.y;
    if nav.is_water(at) {
        return Err("Not in water: click the ground beside a wall");
    }
    let top = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y]
        .into_iter()
        .filter_map(|d| nav.surface_at(at + d).map(|s| s.y))
        .filter(|&y| (2..=MAX_LADDER).contains(&(y - ground)))
        .max()
        .ok_or("Click the ground right beside a wall or cliff 2 to 6 blocks high")?;
    let cells: Vec<IVec3> = (ground..top).map(|y| IVec3::new(at.x, y, at.y)).filter(|&p| !reg.is_solid(world.get(p)) && !reg.is_climbable(world.get(p))).collect();
    if cells.iter().any(|&p| reg.is_liquid(world.get(p))) {
        return Err("Not in water: click the ground beside a wall");
    }
    if cells.is_empty() {
        return Err("There's a ladder here already");
    }
    Ok(cells)
}
