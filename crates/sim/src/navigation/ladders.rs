//! Wooden ladders: fixed to the side of a block, running from the floor below up that face as
//! high as it goes (no limit), they let units climb up and back down (enemies too). The blocks
//! are climbable and not solid; each rung is a place in the navigation graph, joined to the
//! rungs above and below and to ledges beside it (`vs_voxel_adapters::navigation`). A unit on
//! a ladder climbs at a steady speed and holds on when it stops; it never falls off.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_physics::CharacterBody;
use vs_voxel::{BlockRegistry, VoxelWorld};

/// Blocks a second a unit climbs (up or down).
pub const CLIMB_SPEED: f32 = 3.0;
/// Most rungs one order puts up.
pub const MAX_RUNGS: usize = 64;
/// Which way the block a ladder is fixed to lies, for each of `Blocks::ladders`.
pub const FACINGS: [IVec2; 4] = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y];

/// Ladder cells (for drawing), kept up to date from block edits like doors.
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ladders(pub std::collections::BTreeSet<(i32, i32, i32)>);

/// Which way the block the ladder at `p` is fixed to lies (straight across). The first kind of
/// ladder (no facing of its own) leans on whichever neighbour is solid.
pub fn facing(world: &VoxelWorld, reg: &BlockRegistry, blocks: &crate::world::Blocks, p: IVec3) -> Option<IVec2> {
    let b = world.get(p);
    if let Some(k) = blocks.ladders.iter().position(|&l| l == b) {
        return Some(FACINGS[k]);
    }
    (b == blocks.ladder).then(|| FACINGS.into_iter().find(|d| reg.is_solid(world.get(p + IVec3::new(d.x, 0, d.y))))).flatten()
}

/// The ladder block fixed to a block lying `toward`.
pub fn block_for(blocks: &crate::world::Blocks, toward: IVec2) -> vs_voxel::BlockId {
    blocks.ladders[FACINGS.iter().position(|&d| d == toward).unwrap_or(0)]
}

/// Is the body on a ladder (its feet in a climbable cell, or just above one)?
pub fn on_ladder(world: &VoxelWorld, reg: &BlockRegistry, body: &CharacterBody) -> bool {
    let feet = body.position;
    let cell = IVec3::new(feet.x.floor() as i32, (feet.y + 0.05).floor() as i32, feet.z.floor() as i32);
    reg.is_climbable(world.get(cell)) || reg.is_climbable(world.get(cell - IVec3::Y))
}

/// Movement on a ladder, after the unit's walking velocity and gravity are set and before it
/// moves; `next` is where its feet are heading (its next waypoint). Up or down the ladder
/// (`next` in the same column): straight up or down at a steady speed, kept in the middle of
/// the ladder. Stepping off onto a ledge higher up: on up until level with it, then across.
/// Nowhere to go: hold on. True while it's climbing or holding on (so not stuck, and no jump).
pub fn climb(world: &VoxelWorld, reg: &BlockRegistry, body: &mut CharacterBody, next: Option<Vec3>) -> bool {
    if !on_ladder(world, reg, body) {
        return false;
    }
    let feet = body.position;
    let middle = |body: &mut CharacterBody, to: Vec2| {
        let h = (to - Vec2::new(feet.x, feet.z)) * 8.0;
        let h = h.clamp_length_max(CLIMB_SPEED);
        body.velocity.x = h.x;
        body.velocity.z = h.y;
    };
    let column_middle = Vec2::new(feet.x.floor() + 0.5, feet.z.floor() + 0.5);
    let Some(t) = next else {
        if !body.grounded {
            middle(body, column_middle);
            body.velocity.y = 0.0;
        }
        return !body.grounded;
    };
    let dy = t.y - feet.y;
    let same_column = t.x.floor() == feet.x.floor() && t.z.floor() == feet.z.floor();
    if same_column {
        middle(body, Vec2::new(t.x, t.z));
        body.velocity.y = (dy * 10.0).clamp(-CLIMB_SPEED, CLIMB_SPEED);
        return true;
    }
    if dy > -0.05 && feet.y < t.y + 0.05 {
        // Off the top onto a ledge: up until the feet are level with it (pressing toward it,
        // so it steps across as soon as they are).
        body.velocity.y = CLIMB_SPEED;
        return true;
    }
    if dy < -0.3 {
        // Down off the side: no faster than climbing.
        body.velocity.y = body.velocity.y.max(-CLIMB_SPEED);
    }
    false
}

/// Whether a waypoint at `wp` (horizontally close by already) counts as reached from `here`:
/// also its height. On a ladder closely (else it would leave the ladder mid-climb for the next
/// one). On foot, not from well above it: standing on ground right over a waypoint below it
/// (the steps down into a tunnel, the passage under the ground walked on) isn't being there,
/// or the unit goes on along the surface over the rest of the path. (`anywhere`: any height
/// will do, e.g. swimming over the riverbed the waypoint is on, or the waypoint is no longer a
/// place to stand at all, built over since the path was planned.)
pub fn reached(on_ladder: bool, anywhere: bool, here: Vec3, wp: Vec3) -> bool {
    if on_ladder {
        (wp.y - here.y).abs() < 0.3
    } else {
        anywhere || here.y - wp.y < 1.6
    }
}

/// The ladder for a click on a block's face: `cell` is the free cell in front of the face and
/// `toward` the way back to the block (straight across). It runs down from `cell` to the floor
/// (or a ladder already there) and up the face for as long as there's a solid block behind
/// it, at most [`MAX_RUNGS`]. Returns its new cells, bottom first; `Err`: why not.
pub fn plan(world: &VoxelWorld, reg: &BlockRegistry, cell: IVec3, toward: IVec2) -> Result<Vec<IVec3>, &'static str> {
    if toward == IVec2::ZERO || toward.x != 0 && toward.y != 0 {
        return Err("Click the side of a wall or cliff");
    }
    let back = IVec3::new(toward.x, 0, toward.y);
    let free = |p: IVec3| {
        let b = world.get(p);
        !reg.is_solid(b) && !reg.is_liquid(b)
    };
    let behind = |p: IVec3| reg.is_solid(world.get(p + back));
    if !free(cell) && !reg.is_climbable(world.get(cell)) || !behind(cell) {
        return Err("Click the side of a wall or cliff (with room in front of it)");
    }
    // Down to the floor.
    let mut bottom = cell;
    while !reg.is_solid(world.get(bottom - IVec3::Y)) && !reg.is_climbable(world.get(bottom - IVec3::Y)) {
        bottom -= IVec3::Y;
        if !free(bottom) {
            return Err("Not in water: click a face with dry ground below it");
        }
        if !behind(bottom) {
            return Err("Nothing to fix it to on the way down to the ground");
        }
        if cell.y - bottom.y > MAX_RUNGS as i32 {
            return Err("Too far down to the ground");
        }
    }
    // Up while there's a block behind it and room.
    let mut top = cell;
    while behind(top + IVec3::Y) && free(top + IVec3::Y) && (top.y - bottom.y + 1) < MAX_RUNGS as i32 {
        top += IVec3::Y;
    }
    let cells: Vec<IVec3> = (bottom.y..=top.y).map(|y| IVec3::new(cell.x, y, cell.z)).filter(|&p| !reg.is_climbable(world.get(p))).collect();
    if cells.is_empty() {
        return Err("There's a ladder here already");
    }
    Ok(cells)
}

/// [`plan`], refused if workers from `keep` couldn't walk to its foot (e.g. it would stand on a
/// ledge too high to step onto): they'd put up the rungs they can reach from the ground and no
/// more, since the rest are put up standing on the ladder.
pub fn plan_for(nav: &crate::navigation::Navigation, keep: &crate::keep::Keep, keeps: &[crate::keep::Keep], world: &VoxelWorld, reg: &BlockRegistry, cell: IVec3, toward: IVec2) -> Result<Vec<IVec3>, &'static str> {
    let cells = plan(world, reg, cell, toward)?;
    let foot = cells[0];
    // (Nothing gets built close round a keep: not up its walls either.)
    if nav_keeps_near(keeps, foot) {
        return Err("Too close to a keep: keep 4 blocks clear round it");
    }
    // (Already standing on a ladder: the old one's way up is the way.)
    if reg.is_climbable(world.get(foot - IVec3::Y)) {
        return Ok(cells);
    }
    let s = keep.spawn_point(0.0);
    let from = Vec3::new(s.x, nav.ground(s.x, s.z).unwrap_or(0) as f32, s.z);
    let goal = crate::navigation::Goal::Near { column: IVec2::new(foot.x, foot.z), radius: 1, level: Some(foot.y) };
    if nav.find_path_within(from, goal, crate::workers::MOVE_SEARCH).is_none() {
        return Err("Workers can't get to the foot of it (a ledge too high to step onto?): put it where they can walk up to");
    }
    Ok(cells)
}

fn nav_keeps_near(keeps: &[crate::keep::Keep], p: IVec3) -> bool {
    keeps.iter().any(|k| k.distance_xz(p.as_vec3() + Vec3::splat(0.5)) < crate::world_edits::KEEP_CLEARANCE)
}

/// For a click on the top of a block (the ground): the face to put a ladder on, beside the
/// cell above it: the highest wall straight across (at least two blocks, else it's a step).
pub fn face_from_ground(world: &VoxelWorld, reg: &BlockRegistry, cell: IVec3) -> Option<IVec2> {
    let height = |d: IVec2| (0..MAX_RUNGS as i32).take_while(|&k| reg.is_solid(world.get(cell + IVec3::new(d.x, k, d.y)))).count();
    FACINGS.into_iter().map(|d| (height(d), d)).filter(|(h, _)| *h >= 2).max_by_key(|(h, d)| (*h, -d.x, -d.y)).map(|(_, d)| d)
}
