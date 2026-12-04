//! Changing the world: digging, felling trees, building blocks and taking buildings down, and
//! the refunds that go with them.
//!
//! - [`orders`]: the player's orders turned into jobs on the workers' board (dig, level, chop,
//!   walls, stairs, bridges, tunnels, ladders, doorways, cancelling). Command handlers.
//! - [`demolish`]: buildings taken down (destroyed, or blueprints cancelled) and their refunds.
//! - The edits themselves ([`dig`], [`chop`], [`place`]), which workers make when a job is done.

pub mod demolish;
pub mod orders;

pub use demolish::{DESTROY_REFUND_PERCENT, Demolishing, destroy};
pub use orders::*;

use bevy_ecs::prelude::*;
use vs_core::glam::IVec3;
use vs_core::{App, Plugin};
use vs_economy::ResourceId;
use vs_voxel::features::Tree;
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::SimSet;
use crate::resources::WOOD;
use crate::world::Blocks;

/// Pays out demolitions as their blocks come out.
pub struct WorldEditsPlugin;

impl Plugin for WorldEditsPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(demolish::demolish_system.in_set(SimSet::Cleanup));
    }
}

/// Dig out the block at `p`, if there is one that can be dug. What it yields, if anything: built
/// blocks (walls, stairs) give back three quarters of their worth, and blocks of a building
/// being taken down (`demolished()`) nothing, as the building pays its refund itself.
pub fn dig(world: &mut VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, p: IVec3, demolished: impl FnOnce() -> bool) -> Option<(ResourceId, u32)> {
    let b = world.get(p);
    if !(reg.get(b).solid && reg.get(b).hardness > 0) {
        return None;
    }
    world.set(p, BlockId::AIR);
    if demolished() || (blocks.is_player_built(b) && salvage_lost(p)) {
        return None;
    }
    blocks.dig_yield(b)
}

/// Fell `tree`: its logs and leaves come down. The wood it yields.
pub fn chop(world: &mut VoxelWorld, blocks: &Blocks, tree: &Tree) -> (ResourceId, u32) {
    let logs = tree.fell(world, |b| blocks.is_log(b), |b| blocks.is_leaves(b));
    (WOOD, logs * 2)
}

/// Build `block` at `p`. Stone set into a river sinks a foundation down to the bed (not into
/// cells `keep_clear` names, which are blueprint blocks of their own).
pub fn place(world: &mut VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, p: IVec3, block: BlockId, keep_clear: impl Fn(IVec3) -> bool) {
    world.set(p, block);
    if blocks.stone_building().contains(&block) {
        let mut q = p - IVec3::Y;
        while q.y > p.y - 16 && reg.is_liquid(world.get(q)) && !keep_clear(q) {
            world.set(q, block);
            q -= IVec3::Y;
        }
    }
}

/// Blueprint cells may hold air, water or foliage; workers build over them.
pub fn replaceable(world: &VoxelWorld, reg: &BlockRegistry, blocks: &Blocks, p: IVec3) -> bool {
    let b = world.get(p);
    b.is_air() || reg.is_liquid(b) || blocks.is_leaves(b)
}

/// A block can be placed if something solid is below it or beside it (so roofs can be built
/// out from their posts).
pub fn supported(world: &VoxelWorld, reg: &BlockRegistry, p: IVec3) -> bool {
    // (From above too: a pier or arch hangs from the bridge deck.)
    [IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y].iter().any(|&d| reg.is_solid(world.get(p + d)))
}

/// Of built blocks taken down (walls, stairs: not a building, which refunds by its cost), one in
/// four gives nothing back: three quarters of their worth returns, as for buildings destroyed.
/// Which ones by a hash of the cell, the same on every machine.
fn salvage_lost(p: IVec3) -> bool {
    let h = (p.x as u32).wrapping_mul(73_856_093) ^ (p.y as u32).wrapping_mul(19_349_663) ^ (p.z as u32).wrapping_mul(83_492_791);
    (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995) >> 30 == 0
}

